//! Generic, deterministic Python AST abstract interpreter built on `tree-sitter-python`.
//!
//! Shares the core abstract-value lattice (`AbstractValue`, `Env`, `MethodAnalysis`)
//! with the Java verifier (`eval.rs`). Supports:
//! - Constant folding (`int`/`bool`/`str` arithmetic, comparisons, `in`/`not in`,
//!   string indexing & slicing, f-strings, `%` / `.format()` interpolation).
//! - Dead-branch pruning for constant `if`/`elif`/`else` and ternary (`a if c else b`).
//! - Flow-sensitive bounded `list` (`append`, `pop`, `clear`, `x[i]`)
//!   and `dict` (`x[k] = v`, `x.get(k, d)`, `x.pop(k)`, `x.clear()`) tracking (unmodeled mutations
//!   widen to `Opaque(Unknown)`).
//! - Generic validation guards (`if not normalized_x.startswith(b): return` when `normalized_x`
//!   comes from `realpath`/`normpath`/`.resolve()`).
//! - CWE-typed standard Python/Flask/Django sanitizers (`html.escape`, `markupsafe.escape`,
//!   `shlex.quote`, `urllib.parse.quote`, `os.path.basename`, `secure_filename`).
//! - Standard Python/Flask/Django external taint sources and sinks.
//!
//! **Fail-safe invariant:** Unmodeled constructs or step-budget exhaustion collapse to
//! `AbstractValue::Unknown`, which **never** refutes a Stage-1 finding.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tree_sitter::{Node, Parser, Tree};

use super::eval::{
    eval_binary, is_nontrivial_base_prefix, is_weak_hash_algorithm, AbstractValue, Env, ListState,
    MapState, MethodAnalysis, SinkObservation, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_DESER,
    CWE_MASK_PATH, CWE_MASK_TRUST, CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use super::FileMethodAnalyses;

mod addresses;
mod checks;
mod guards;
mod helpers;
mod responses;
mod sinks;

pub(super) use helpers::is_one_statement;
use helpers::{
    clause_block, collect_all_identifiers, collect_escaped_identifiers, eval_py_pure_call,
    handle_config_call, is_non_html_return_expr, is_py_source_call, parse_python_string,
    root_identifier, widen_var,
};
pub(crate) use responses::{is_plain_content_type, is_type_of};

const MAX_LIST_SLOTS: usize = 64;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_PY_EVAL_DEPTH: u16 = 160;
/// Key present in the tracked entries of a `ConfigParser`.
const CONFIG_MARKER: &str = "\0config";
const MAX_PY_GUARD_DEPTH: u8 = 64;
const MAX_PY_STEPS: u32 = 1_500;
const MAX_PY_STANDALONE_SCAN_NODES: usize = 60_000;
/// Steps one followed helper may take, all helpers of a function together, and how deep they nest.
const MAX_HELPER_STEPS: u32 = 400;
const MAX_ALL_HELPER_STEPS: u32 = 16_000;
const MAX_HELPER_DEPTH: u8 = 4;
const MAX_HELPER_FILE_BYTES: u64 = 512 * 1024;
const MAX_PROJECT_MODULES: usize = 128;

pub(crate) type PyCalledSinkHit = (SinkObservation, Option<String>, Option<u64>);
type PyCalledSinkEntry = (PathBuf, SinkObservation, Option<String>, Option<u64>);

/// Thread-safe collector of sinks discovered in other Python project files when untrusted
/// input from a route/handler flows across module boundaries (`views.py -> service.py -> repo.py`).
#[derive(Default)]
pub(crate) struct PyCalledSinks {
    sinks: Mutex<Vec<PyCalledSinkEntry>>,
}

impl PyCalledSinks {
    pub(crate) fn note_sinks(
        &self,
        target_path: &Path,
        sinks: &[SinkObservation],
        caller_rel: &str,
        caller_line: u64,
    ) {
        if sinks.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.sinks.lock() {
            for sink in sinks {
                guard.push((
                    target_path.to_path_buf(),
                    sink.clone(),
                    (!caller_rel.is_empty()).then(|| caller_rel.to_owned()),
                    (caller_line > 0).then_some(caller_line),
                ));
            }
        }
    }

    pub(crate) fn take_called_sinks(&self) -> HashMap<PathBuf, Vec<PyCalledSinkHit>> {
        let mut by_file: HashMap<PathBuf, Vec<PyCalledSinkHit>> = HashMap::new();
        if let Ok(mut guard) = self.sinks.lock() {
            for (path, sink, caller_rel, caller_line) in guard.drain(..) {
                by_file
                    .entry(path)
                    .or_default()
                    .push((sink, caller_rel, caller_line));
            }
        }
        for sinks in by_file.values_mut() {
            sinks.sort_by_key(|(s, _, _)| (s.line, s.cwe, s.rule_id));
        }
        by_file
    }
}

/// Fast conservative check for Python files that may act as cross-file entry points (route
/// handlers, views, endpoints) even when the file itself contains no sink calls.
pub(crate) fn might_contain_py_entrypoint(src: &str) -> bool {
    const TOKENS: &[&str] = &[
        "@app.",
        "@router.",
        "@bp.",
        "@blueprint.",
        "@api.",
        "@views.",
        "@csrf_exempt",
        "@require_",
        "@login_required",
        "@api_view",
        "request.",
        "Request",
        "Query(",
        "Path(",
        "Body(",
        "Form(",
        "Header(",
        "Cookie(",
        "Depends(",
        "HttpRequest",
        "tornado.web",
        "aiohttp.web",
        "web.Request",
        "BaseHTTPRequestHandler",
    ];
    TOKENS.iter().any(|t| src.contains(t))
}
/// Kinds of values kept in `Env::obj_concrete` next to project class names.
const KIND_JSON: &str = "\0json";
const KIND_TEMPLATE: &str = "\0template";
const KIND_LIST: &str = "\0list";
/// Prefix marking a same-file class in `Env::obj_concrete` / `resolve_instance_class`
/// (distinct from Python relative module paths starting with `.`).
const LOCAL_CLASS_PREFIX: &str = "\x01";

std::thread_local! {
    static PY_PARSER: std::cell::RefCell<Parser> = {
        let mut p = Parser::new();
        let _ = p.set_language(&tree_sitter_python::LANGUAGE.into());
        std::cell::RefCell::new(p)
    };
}

pub(crate) fn parse_python(source: &str) -> Option<Tree> {
    PY_PARSER.with(|cell| cell.borrow_mut().parse(source, None))
}

pub(crate) fn might_contain_py_sink(src: &str) -> bool {
    if super::frameworks::python::might_contain_py_framework_sink(src) {
        return true;
    }
    src.contains("open(")
        || src.contains("import re\n")
        || src.contains("from re import")
        || src.contains("regex")
        || src.contains("random")
        || src.contains("password")
        || src.contains("getpass")
        || src.contains("traceback")
        || src.contains("exc_info")
        || src.contains("except Exception as")
        || src.contains("tarfile")
        || src.contains("xml.sax")
        || src.contains("ssl")
        || src.contains("SSL")
        || src.contains("generate_private_key")
        || src.contains("PublicKey")
        || src.contains("mktemp")
        || src.contains("AutoAddPolicy")
        || src.contains("Flask(")
        || src.contains("send_header")
        || src.contains("HTTPRequestHandler")
        || src.contains("CORSMiddleware")
        || src.contains("flask_cors")
        || src.contains("CORS_ALLOW_CREDENTIALS")
        || src.contains("requests")
        || src.contains("httpx")
        || src.contains("aiohttp")
        || src.contains("urllib3")
        || src.contains("SQLAlchemy")
        || src.contains("popen")
        || src.contains("subprocess")
        || src.contains("os.system")
        || src.contains("os.popen")
        || src.contains("eval(")
        || src.contains("exec(")
        || src.contains("pickle.")
        || src.contains("yaml.load")
        || src.contains(".execute(")
        || src.contains("XPath(")
        || src.contains(".xpath(")
        || src.contains("redirect(")
        || src.contains("render_template_string")
        || src.contains("make_response")
        || src.contains("search_s(")
        || src.contains("hashlib")
        || src.contains("set_cookie(")
        || src.contains("SESSION_COOKIE_HTTPONLY")
        || src.contains("verify=")
        || src.contains("_create_unverified_context")
        || src.contains("CERT_NONE")
        || src.contains("ssl=False")
        || src.contains("cPickle")
        || src.contains("dill.")
        || src.contains("XMLParser(")
        || src.contains("etree.parse")
        || src.contains("etree.fromstring")
        || src.contains("session[")
        || src.contains("debug=True")
        || src.contains("json.dumps")
        || src.contains("request.")
}

struct PyModuleInfo<'t> {
    /// Top-level names assigned exactly once, with the assigned expression.
    values: HashMap<String, Node<'t>>,
    /// Top-level functions by name and methods of top-level classes as `Class.method`. Left out
    /// when decorated, defined twice or assigned again, because then the body is not the whole story.
    functions: HashMap<String, Node<'t>>,
    classes: HashSet<String>,
    /// Upper-case module names assigned one string literal.
    constants: HashMap<String, String>,
    imports: HashSet<String>,
    import_bindings: HashMap<String, String>,
    defined_fns: HashSet<String>,
}

fn record_import_node(
    node: Node<'_>,
    source: &str,
    imports: &mut HashSet<String>,
    bindings: &mut HashMap<String, String>,
) {
    let raw = node.utf8_text(source.as_bytes()).unwrap_or("");
    if !raw.is_empty() {
        imports.insert(raw.to_owned());
    }
    match node.kind() {
        "import_statement" => {
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                match ch.kind() {
                    "dotted_name" => {
                        let name = ch.utf8_text(source.as_bytes()).unwrap_or("").trim();
                        if !name.is_empty() {
                            let root = name.split('.').next().unwrap_or(name);
                            bindings.insert(root.to_owned(), root.to_owned());
                            bindings.insert(name.to_owned(), name.to_owned());
                        }
                    }
                    "aliased_import" => {
                        let orig = ch
                            .child_by_field_name("name")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        let alias = ch
                            .child_by_field_name("alias")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        if !orig.is_empty() && !alias.is_empty() {
                            bindings.insert(alias.to_owned(), orig.to_owned());
                        }
                    }
                    _ => {}
                }
            }
        }
        "import_from_statement" => {
            let mod_node = node.child_by_field_name("module_name");
            let mod_name = mod_node
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                .unwrap_or("")
                .trim();
            let mod_id = mod_node.map(|n| n.id());
            let join_mod = |m: &str, sym: &str| -> String {
                if m.is_empty() {
                    sym.to_owned()
                } else if m.ends_with('.') {
                    format!("{m}{sym}")
                } else {
                    format!("{m}.{sym}")
                }
            };
            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                if mod_id == Some(ch.id()) {
                    continue;
                }
                match ch.kind() {
                    "dotted_name" => {
                        let sym = ch.utf8_text(source.as_bytes()).unwrap_or("").trim();
                        if !sym.is_empty() {
                            bindings.insert(sym.to_owned(), join_mod(mod_name, sym));
                        }
                    }
                    "aliased_import" => {
                        let orig = ch
                            .child_by_field_name("name")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        let alias = ch
                            .child_by_field_name("alias")
                            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                            .unwrap_or("")
                            .trim();
                        if !orig.is_empty() && !alias.is_empty() {
                            bindings.insert(alias.to_owned(), join_mod(mod_name, orig));
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn collect_py_module_info<'t>(root: Node<'t>, source: &str) -> PyModuleInfo<'t> {
    let mut info = PyModuleInfo {
        values: HashMap::new(),
        functions: HashMap::new(),
        classes: HashSet::new(),
        constants: HashMap::new(),
        imports: HashSet::new(),
        import_bindings: HashMap::new(),
        defined_fns: HashSet::new(),
    };
    // 1. Collect module-level imports (including inside top-level `if`/`try`/`with` guards,
    //    without descending into function/class bodies).
    let mut imp_stack = vec![root];
    let mut imp_visited = 0usize;
    while let Some(node) = imp_stack.pop() {
        imp_visited += 1;
        if imp_visited > 8_192 {
            break;
        }
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                record_import_node(node, source, &mut info.imports, &mut info.import_bindings);
            }
            "function_definition" | "class_definition" => {}
            _ => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    imp_stack.push(ch);
                }
            }
        }
    }
    let bytes = source.as_bytes();
    for node in root.named_children(&mut root.walk()) {
        let Some(assign) = node
            .named_child(0)
            .filter(|n| node.kind() == "expression_statement" && n.kind() == "assignment")
        else {
            continue;
        };
        let (Some(left), Some(right)) = (
            assign.child_by_field_name("left"),
            assign.child_by_field_name("right"),
        ) else {
            continue;
        };
        let name = left.utf8_text(bytes).unwrap_or("");
        let is_constant = left.kind() == "identifier"
            && !name.contains(|c: char| c.is_ascii_lowercase())
            && right.kind() == "string"
            && !source.contains(&format!("global {name}"));
        let literal = right.utf8_text(bytes).unwrap_or("");
        if let (true, Some(value)) = (
            is_constant,
            super::frameworks::literal_text(literal).filter(|v| !v.is_empty()),
        ) {
            if info.constants.insert(name.to_owned(), value).is_some() {
                info.constants.insert(name.to_owned(), String::new());
            }
        }
    }
    info.constants.retain(|_, value| !value.is_empty());
    // 2. Collect every function name defined in this file so same-file helpers are never
    //    mistaken for library sanitizers.
    let mut fn_stack = vec![root];
    let mut unclear: HashSet<String> = HashSet::new();
    let mut reassigned: HashSet<String> = HashSet::new();
    let mut fn_visited = 0usize;
    while let Some(node) = fn_stack.pop() {
        fn_visited += 1;
        if fn_visited > 16_384 {
            break;
        }
        if node.kind() == "function_definition" {
            if let Some(name) = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            {
                if !name.is_empty() {
                    info.defined_fns.insert(name.to_owned());
                    if let Some(key) = helper_key(node, name, source) {
                        if info.functions.insert(key.clone(), node).is_some() {
                            unclear.insert(key);
                        }
                    } else {
                        unclear.insert(name.to_owned());
                    }
                }
            }
        }
        if node.kind() == "class_definition" && node.parent().is_some_and(|p| p.id() == root.id()) {
            if let Some(name) = node.child_by_field_name("name") {
                info.classes
                    .insert(name.utf8_text(bytes).unwrap_or("").to_owned());
            }
        }
        if matches!(node.kind(), "assignment" | "augmented_assignment") {
            if let Some(left) = node.child_by_field_name("left") {
                let name = left.utf8_text(bytes).unwrap_or("").to_owned();
                let top = node
                    .parent()
                    .and_then(|p| p.parent())
                    .is_some_and(|p| p.id() == root.id());
                if let Some(right) = node.child_by_field_name("right").filter(|_| top) {
                    if info.values.insert(name.clone(), right).is_some() {
                        reassigned.insert(name.clone());
                    }
                }
                unclear.insert(name);
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            fn_stack.push(ch);
        }
    }
    info.functions.retain(|key, _| !unclear.contains(key));
    info.values.retain(|key, _| !reassigned.contains(key));
    // `put = requests.put` is another name for an imported one.
    let aliases: Vec<(String, String)> = info
        .values
        .iter()
        .filter(|(_, v)| v.kind() == "attribute")
        .filter_map(|(name, v)| {
            let text = v.utf8_text(bytes).ok()?;
            let (head, tail) = text.split_once('.')?;
            let bound = info.import_bindings.get(head)?;
            Some((name.clone(), format!("{bound}.{tail}")))
        })
        .collect();
    info.import_bindings.extend(aliases);
    info
}

/// `name` for a top-level function, `Class.name` for a method of a top-level class (which may have
/// decorators), `None` for a decorated or nested one.
fn helper_key(def: Node<'_>, name: &str, source: &str) -> Option<String> {
    let parent = def.parent()?;
    match parent.kind() {
        "module" => Some(name.to_owned()),
        "block" => {
            let class = parent.parent().filter(|c| c.kind() == "class_definition")?;
            let mut outer = class.parent()?;
            if outer.kind() == "decorated_definition" {
                outer = outer.parent()?;
            }
            if outer.kind() != "module" {
                return None;
            }
            let class = class.child_by_field_name("name")?;
            Some(format!(
                "{}.{name}",
                class.utf8_text(source.as_bytes()).ok()?
            ))
        }
        _ => None,
    }
}

struct ParsedModule {
    path: PathBuf,
    rel_path: String,
    source: String,
    tree: Tree,
    /// What `collect_py_module_info` found, with byte ranges instead of nodes: walking the whole
    /// tree again for every followed call is slow.
    functions: HashMap<String, std::ops::Range<usize>>,
    values: HashMap<String, std::ops::Range<usize>>,
    classes: HashSet<String>,
    constants: HashMap<String, String>,
    imports: HashSet<String>,
    import_bindings: HashMap<String, String>,
    defined_fns: HashSet<String>,
}

impl ParsedModule {
    fn info(&self) -> PyModuleInfo<'_> {
        let root = self.tree.root_node();
        let nodes = |ranges: &HashMap<String, std::ops::Range<usize>>| {
            ranges
                .iter()
                .filter_map(|(name, r)| {
                    let node = root.descendant_for_byte_range(r.start, r.end)?;
                    (node.byte_range() == *r).then(|| (name.clone(), node))
                })
                .collect()
        };
        PyModuleInfo {
            values: nodes(&self.values),
            functions: nodes(&self.functions),
            classes: self.classes.clone(),
            constants: self.constants.clone(),
            imports: self.imports.clone(),
            import_bindings: self.import_bindings.clone(),
            defined_fns: self.defined_fns.clone(),
        }
    }
}
/// Path, change time and size of a module file, to notice edits between two scans.
type ModuleStamp = (std::path::PathBuf, Option<std::time::SystemTime>, u64);
type CachedModule = (ModuleStamp, Option<std::rc::Rc<ParsedModule>>);
std::thread_local! {
    static PROJECT_MODULES: std::cell::RefCell<HashMap<std::path::PathBuf, CachedModule>> =
        std::cell::RefCell::new(HashMap::new());
}

/// The project file of a dotted or relative module name (`lib.web`, `.repo`, `..db.repo`),
/// parsed once per thread. Supports root-relative, relative-to-current-file, sibling, and `src/`
/// layouts while strictly staying inside `root`.
fn project_module(
    root: &Path,
    current_rel: &str,
    dotted: &str,
) -> Option<std::rc::Rc<ParsedModule>> {
    let plain =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let leading_dots = dotted.bytes().take_while(|&b| b == b'.').count();
    let rest = &dotted[leading_dots..];
    if rest.is_empty() || !rest.split('.').all(plain) {
        return None;
    }
    let rel_subpath = rest.replace('.', "/");
    let current_dir = Path::new(current_rel)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    let mut candidates: Vec<PathBuf> = Vec::new();
    if leading_dots > 0 {
        let mut anchor = current_dir.to_path_buf();
        for _ in 1..leading_dots {
            if !anchor.pop() {
                return None;
            }
        }
        candidates.push(root.join(anchor).join(&rel_subpath));
    } else {
        candidates.push(root.join(&rel_subpath));
        if !current_dir.as_os_str().is_empty() {
            candidates.push(root.join(current_dir).join(&rel_subpath));
        }
        candidates.push(root.join("src").join(&rel_subpath));
    }
    let (base, stamp) = candidates.into_iter().find_map(|base| {
        let found = [base.with_extension("py"), base.join("__init__.py")]
            .into_iter()
            .find_map(|p| {
                let m = std::fs::symlink_metadata(&p).ok()?;
                (m.is_file() && m.len() <= MAX_HELPER_FILE_BYTES)
                    .then(|| (p, m.modified().ok(), m.len()))
            })?;
        Some((base, found))
    })?;
    PROJECT_MODULES.with(|cache| {
        if let Some((_, known)) = cache.borrow().get(&base).filter(|(s, _)| *s == stamp) {
            return known.clone();
        }
        let parsed = std::fs::read_to_string(&stamp.0).ok().and_then(|source| {
            let tree = parse_python(&source)?;
            let info = collect_py_module_info(tree.root_node(), &source);
            let ranges = |nodes: HashMap<String, Node<'_>>| {
                nodes
                    .into_iter()
                    .map(|(name, n)| (name, n.byte_range()))
                    .collect()
            };
            let functions = ranges(info.functions);
            let values = ranges(info.values);
            let (classes, constants) = (info.classes, info.constants);
            let (imports, import_bindings) = (info.imports, info.import_bindings);
            let defined_fns = info.defined_fns;
            let rel_path = stamp
                .0
                .strip_prefix(root)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            Some(std::rc::Rc::new(ParsedModule {
                path: stamp.0.clone(),
                rel_path,
                source,
                tree,
                functions,
                values,
                classes,
                constants,
                imports,
                import_bindings,
                defined_fns,
            }))
        });
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_PROJECT_MODULES {
            cache.clear();
        }
        cache.insert(base, (stamp, parsed.clone()));
        parsed
    })
}

#[cfg(test)]
pub(crate) fn analyze_python_source(
    source: &str,
    root: &Path,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
) -> Option<FileMethodAnalyses> {
    analyze_python_source_in(source, root, "", only_lines, prefilter_fns, None)
}

pub(crate) fn analyze_python_source_in(
    source: &str,
    root: &Path,
    current_rel: &str,
    only_lines: Option<&HashSet<u64>>,
    prefilter_fns: bool,
    called_sinks: Option<&PyCalledSinks>,
) -> Option<FileMethodAnalyses> {
    // Run the pre-filter ONCE per file (never per nested `def`) to avoid quadratic scanning.
    // Keep cross-file route/handler files eligible when `called_sinks` is active.
    if only_lines.is_none()
        && prefilter_fns
        && !might_contain_py_sink(source)
        && !(called_sinks.is_some() && might_contain_py_entrypoint(source))
    {
        return Some(Vec::new());
    }
    let tree = parse_python(source)?;
    let module_info = collect_py_module_info(tree.root_node(), source);
    let mut results = Vec::new();
    let mut stack = vec![tree.root_node()];
    let mut found_fn = false;

    while let Some(node) = stack.pop() {
        if node.kind() == "function_definition" {
            found_fn = true;
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let should_analyze = match only_lines {
                Some(lines) => lines.iter().any(|&l| l >= start && l <= end),
                None => true,
            };
            if should_analyze {
                let ev = PyEvaluator::new(source, &module_info, root, current_rel, called_sinks);
                let analysis = ev.analyze_function(node);
                results.push(((start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }

    // Also handle top-level script code (scripts without functions, e.g. CLI tools),
    // and top-level TLS-verification bypasses in modules that also define functions.
    let root_node = tree.root_node();
    let has_top_level_code = root_node.named_children(&mut root_node.walk()).any(|n| {
        !matches!(
            n.kind(),
            "function_definition"
                | "class_definition"
                | "decorated_definition"
                | "import_statement"
                | "import_from_statement"
                | "comment"
        )
    });
    if !found_fn || (only_lines.is_none() && has_top_level_code) {
        let start = root_node.start_position().row as u64 + 1;
        let end = root_node.end_position().row as u64 + 1;
        let ev = PyEvaluator::new(source, &module_info, root, current_rel, called_sinks);
        let analysis = ev.analyze_block_node(root_node);
        if !found_fn || !analysis.detected_sinks.is_empty() {
            results.push(((start, end), analysis));
        }
    }

    if only_lines.is_none() {
        let mut found = checks::check_patterns(root_node, source, &module_info);
        found.extend(sinks::cookie_settings(root_node, source));
        found.extend(sinks::cors_settings(root_node, source));
        if !found.is_empty() {
            let analysis = MethodAnalysis {
                detected_sinks: found,
                incomplete: true,
                ..MethodAnalysis::default()
            };
            results.push(((0, u64::MAX), analysis));
        }
    }

    Some(results)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowAction {
    Continue,
    Break,
    Return,
}

use super::eval::{carries_input, is_guess, GUESSED};

struct PyEvaluator<'a> {
    source: &'a str,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    /// Variables at the `break` and `continue` statements of each loop being run.
    jumps: Vec<Option<Env>>,
    is_route_handler: bool,
    is_fastapi_json_route: bool,
    steps: u32,
    budget_exhausted: bool,
    analysis: MethodAnalysis,
    /// Module-level + function-local import statements.
    imports: HashSet<String>,
    /// Local symbol -> canonical imported path (e.g. `escape` -> `re.escape` or `html.escape`).
    import_bindings: HashMap<String, String>,
    /// All function names defined in this file (never treated as library sanitizers).
    file_defined_fns: &'a HashSet<String>,
    constants: &'a HashMap<String, String>,
    module: &'a PyModuleInfo<'a>,
    root: &'a Path,
    current_rel: &'a str,
    called_sinks: Option<&'a PyCalledSinks>,
    /// Root entry point (`(rel_path, line)`) that started a cross-file call chain, preserved across
    /// nested helper hops so `FlowReported` traces point back to the route/handler.
    entry_origin: Option<(String, u64)>,
    /// Class the analyzed method belongs to.
    class: String,
    /// Every route of this handler is a fixed text, so `request.path` is one of them.
    fixed_route: bool,
    /// A method of a `BaseHTTPRequestHandler`, whose `self` holds the request.
    http_handler: bool,
    helper_depth: u8,
    helper_steps: u32,
    /// Join of the values returned so far by the helper being followed.
    returned: Option<AbstractValue>,
    /// Tracks variables holding an `lxml.etree.XMLParser` configured safely (`resolve_entities=False`).
    safe_xml_parsers: HashSet<String>,
    /// Tracks variables unconditionally bound to a fixed-host URL expression (never reassigned).
    fixed_host_url_vars: HashSet<String>,
    /// Tracks list variables initialized with a safe non-shell literal executable at index 0
    /// (e.g. `cmd = ["ffmpeg", ...]`), invalidated on reassignment or index-0 mutation.
    safe_argv_list_vars: HashSet<String>,
    /// Immutable `*command` varargs tuple parameters whose element 0 is a fixed non-shell program.
    safe_argv_tuple_vars: HashSet<String>,
}

impl<'a> PyEvaluator<'a> {
    fn new(
        source: &'a str,
        module_info: &'a PyModuleInfo<'a>,
        root: &'a Path,
        current_rel: &'a str,
        called_sinks: Option<&'a PyCalledSinks>,
    ) -> Self {
        Self {
            source,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            jumps: Vec::new(),
            is_route_handler: false,
            is_fastapi_json_route: false,
            steps: 0,
            budget_exhausted: false,
            analysis: MethodAnalysis::default(),
            imports: module_info.imports.clone(),
            import_bindings: module_info.import_bindings.clone(),
            file_defined_fns: &module_info.defined_fns,
            constants: &module_info.constants,
            module: module_info,
            root,
            current_rel,
            called_sinks,
            entry_origin: None,
            class: String::new(),
            fixed_route: false,
            http_handler: false,
            helper_depth: 0,
            helper_steps: MAX_ALL_HELPER_STEPS,
            returned: None,
            safe_xml_parsers: HashSet::new(),
            fixed_host_url_vars: HashSet::new(),
            safe_argv_list_vars: HashSet::new(),
            safe_argv_tuple_vars: HashSet::new(),
        }
    }

    fn analyze_function(mut self, fn_node: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        for (name, value) in self.constants {
            env.vars
                .insert(name.clone(), AbstractValue::ConstStr(value.clone()));
        }
        if let Some(class) = fn_node
            .parent()
            .and_then(|b| {
                if b.kind() == "decorated_definition" {
                    b.parent()
                } else {
                    Some(b)
                }
            })
            .and_then(|b| b.parent())
            .filter(|c| c.kind() == "class_definition")
        {
            self.class = class
                .child_by_field_name("name")
                .map_or(String::new(), |n| self.text(n).to_owned());
            self.http_handler = class
                .child_by_field_name("superclasses")
                .is_some_and(|s| self.text(s).contains("HTTPRequestHandler"));
        }
        let mut dec_txt_opt: Option<&'a str> = None;
        // Detect Flask/FastAPI/Django route handlers (decorated with @*.route/@*.get/@*.post etc.)
        // so ordinary helper functions don't flag every `return` as XSS.
        if let Some(parent) = fn_node.parent() {
            if parent.kind() == "decorated_definition" {
                let dec_txt = self.text(parent);
                if super::frameworks::python::is_py_route_decorator(dec_txt) {
                    self.is_route_handler = true;
                    dec_txt_opt = Some(dec_txt);
                    self.fixed_route = self.imports.iter().any(|i| i.contains("flask"))
                        && super::frameworks::python::has_only_fixed_routes(dec_txt, self.source);
                }
            }
        }
        let header = dec_txt_opt.map_or("", |dec| match fn_node.parent() {
            Some(p) => dec[..fn_node.start_byte() - p.start_byte()].trim(),
            None => dec,
        });
        let fastapi = self.imports.iter().any(|i| i.contains("fastapi"));
        let mut has_fastapi_param = false;
        if let Some(params) = fn_node.child_by_field_name("parameters") {
            let mut c = params.walk();
            for ch in params.named_children(&mut c) {
                let name = match ch.kind() {
                    "identifier" => self.text(ch),
                    "typed_parameter" | "default_parameter" | "typed_default_parameter" => ch
                        .child_by_field_name("name")
                        .or_else(|| ch.named_child(0))
                        .map(|n| self.text(n))
                        .unwrap_or(""),
                    _ => "",
                };
                if !name.is_empty() && name != "self" && name != "cls" {
                    let ptxt = self.text(ch);
                    let is_annotated =
                        super::frameworks::python::is_py_annotated_source_param(ptxt);
                    if is_annotated || ptxt.contains("Depends(") {
                        has_fastapi_param = true;
                    }
                    let val = if is_annotated {
                        AbstractValue::Tainted
                    } else {
                        super::frameworks::python::route_param_value(header, name, ptxt, fastapi)
                    };
                    env.vars.insert(name.to_owned(), val);
                }
            }
        }
        if self.sends_request(fn_node) {
            env.obj_concrete
                .insert("request".to_owned(), checks::KIND_BUILT.to_owned());
        }
        if let Some(dec_txt) = dec_txt_opt {
            let dec_header = dec_txt
                .split("\ndef ")
                .next()
                .and_then(|s| s.split("\nasync def ").next())
                .unwrap_or(dec_txt);
            let fastapi_imported = self.imports.iter().any(|i| i.contains("fastapi"));
            let explicitly_html = dec_header.contains("HTMLResponse");
            let looks_fastapi = fastapi_imported
                && (has_fastapi_param
                    || dec_header.contains("response_model")
                    || dec_header.contains(".api_route(")
                    || !dec_header.contains(".route("));
            if looks_fastapi && !explicitly_html {
                self.is_fastapi_json_route = true;
            }
        }
        if let Some(body) = fn_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
            if self.budget_exhausted {
                self.scan_standalone_sinks_fallback(body, true);
            }
        }
        self.drop_path_probes();
        self.analysis
    }

    fn analyze_block_node(mut self, root: Node<'a>) -> MethodAnalysis {
        let mut env = Env::default();
        let _ = self.exec_stmt(root, &mut env);
        if self.budget_exhausted {
            self.scan_standalone_sinks_fallback(root, false);
        }
        self.drop_path_probes();
        self.analysis
    }

    /// `request` or `request.x` where the code made `request` itself: `request = Request(url)`, a
    /// dict, or `from urllib import request`.
    fn own_request(&self, text: &str, env: &Env) -> bool {
        text.split('.').next() == Some("request")
            && (env
                .obj_concrete
                .get("request")
                .is_some_and(|k| k == checks::KIND_BUILT)
                || self
                    .import_bindings
                    .get("request")
                    .is_some_and(|b| b == "urllib.request"))
    }

    /// `r.args` after `from flask import request as r`, as `request.args`.
    fn request_alias(&self, text: &str) -> Option<String> {
        let head = text.split('.').next().filter(|h| *h != "request")?;
        let bound = self.import_bindings.get(head)?;
        matches!(
            bound.as_str(),
            "flask.request" | "quart.request" | "bottle.request"
        )
        .then(|| format!("request{}", &text[head.len()..]))
    }

    /// Looking a path up says little next to opening it.
    fn drop_path_probes(&mut self) {
        let probe = |s: &SinkObservation| s.rule_id == checks::PATH_PROBE_RULE;
        let sinks = &mut self.analysis.detected_sinks;
        if sinks.iter().any(|s| s.cwe == "CWE-22" && !probe(s)) {
            sinks.retain(|s| !probe(s));
        }
        // One is enough to look at the function.
        let mut first = true;
        sinks.retain(|s| !probe(s) || std::mem::take(&mut first));
    }

    fn text(&self, node: Node<'a>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn line_of(&self, node: Node<'a>) -> u64 {
        node.start_position().row as u64 + 1
    }

    fn expired(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        if self.steps > MAX_PY_STEPS {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            true
        } else {
            false
        }
    }

    fn mark_line(&mut self, node: Node<'a>) {
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
        if end.saturating_sub(start) <= 6 {
            for l in start..=end {
                self.analysis.reachable_lines.insert(l);
            }
        } else {
            self.analysis.reachable_lines.insert(start);
        }
    }

    fn mark_pruned(&mut self, node: Node<'a>) {
        if self.in_loop_depth > 0 {
            return;
        }
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
        self.analysis.pruned_ranges.push((start, end));
    }

    fn record_sink_args(&mut self, line: u64, mask: u32, args: &[AbstractValue]) {
        self.analysis
            .line_sink_args
            .entry((line, mask))
            .or_default()
            .extend(args.iter().cloned());
        // A guess keeps quiet, but it proves nothing.
        if mask & GUESSED != 0 && args.iter().any(is_guess) {
            self.analysis
                .line_sink_args
                .entry((line, mask))
                .or_default()
                .push(AbstractValue::Tainted);
        }
    }

    fn exec_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        if self.eval_depth >= MAX_PY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            return FlowAction::Continue;
        }
        self.eval_depth += 1;
        let res = self.exec_stmt_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn exec_stmt_inner(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        match node.kind() {
            "module" | "block" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    // Nested definitions/classes can mutate outer locals via closures or
                    // `nonlocal`: mark the enclosing function incomplete and havoc captures.
                    if matches!(
                        ch.kind(),
                        "function_definition" | "decorated_definition" | "class_definition"
                    ) {
                        self.analysis.incomplete = true;
                        self.havoc_py_assigned_vars(ch, env);
                        continue;
                    }
                    let act = self.exec_stmt(ch, env);
                    if act != FlowAction::Continue {
                        return act;
                    }
                }
                FlowAction::Continue
            }
            "import_statement" | "import_from_statement" => {
                self.mark_line(node);
                record_import_node(
                    node,
                    self.source,
                    &mut self.imports,
                    &mut self.import_bindings,
                );
                FlowAction::Continue
            }
            "expression_statement" => {
                self.mark_line(node);
                let mut c = node.walk();
                for expr in node.named_children(&mut c) {
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "return_statement" => {
                self.mark_line(node);
                let line = self.line_of(node);
                if self.helper_depth > 0 {
                    let v = node
                        .named_child(0)
                        .map_or(AbstractValue::Clean, |expr| self.eval_expr(expr, env));
                    self.returned = Some(match self.returned.take() {
                        Some(prev) => prev.join(&v),
                        None => v,
                    });
                    return FlowAction::Return;
                }
                if let Some(expr) = node.named_child(0) {
                    let v = self.eval_expr(expr, env);
                    let v = self.response_body(expr, v, env);
                    self.check_error_in_response(expr, line, env);
                    if self.is_route_handler && !self.is_fastapi_json_route {
                        self.check_stored_rows(expr, line);
                    }
                    // Only treat `return` as an HTTP HTML XSS sink inside non-JSON route handlers
                    // returning non-dict/list/model values.
                    if self.is_route_handler
                        && !self.is_fastapi_json_route
                        && !is_non_html_return_expr(expr, env, self.source)
                    {
                        self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(&v));
                        if v.is_tainted_for(CWE_MASK_XSS) {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: "CWE-79",
                                rule_id: "otto.verifier.python.reflected-xss",
                                message:
                                    "Tainted data is returned directly in an HTTP response body.",
                            });
                        }
                    }
                }
                FlowAction::Return
            }
            "raise_statement" => {
                self.mark_line(node);
                FlowAction::Return
            }
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                if let Some(seen) = self.jumps.last_mut() {
                    *seen = Some(seen.take().map_or_else(|| env.clone(), |e| e.join(env)));
                }
                FlowAction::Break
            }
            "if_statement" => self.exec_if(node, env),
            "try_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                let before_try = env.clone();
                let mut after_body = env.clone();
                let mut body_act = FlowAction::Continue;
                if let Some(body) = node.child_by_field_name("body") {
                    body_act = self.exec_stmt(body, &mut after_body);
                }
                // Any exception can fire before or mid-way through `try`, so handlers see
                // `before_try ⊔ after_body` with try-assigned vars havoced.
                let mut except_entry = before_try.join(&after_body);
                if let Some(body) = node.child_by_field_name("body") {
                    self.havoc_py_assigned_vars(body, &mut except_entry);
                }
                let mut normal_exit = after_body.clone();
                let mut joined_exits: Option<Env> = None;
                let mut finally_body: Option<Node<'a>> = None;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "else_clause" => {
                            if let Some(b) = clause_block(ch) {
                                let _ = self.exec_stmt(b, &mut normal_exit);
                            }
                        }
                        "except_clause" | "except_group_clause" => {
                            if let Some(b) = clause_block(ch) {
                                let mut handler_env = except_entry.clone();
                                self.note_bound_kind(ch, &mut handler_env);
                                let hact = self.exec_stmt(b, &mut handler_env);
                                if hact != FlowAction::Return {
                                    joined_exits = Some(match joined_exits {
                                        Some(acc) => acc.join(&handler_env),
                                        None => handler_env,
                                    });
                                }
                            }
                        }
                        "finally_clause" => {
                            finally_body = clause_block(ch);
                        }
                        _ => {}
                    }
                }
                let mut combined = match (body_act == FlowAction::Return, joined_exits) {
                    (false, Some(h)) => normal_exit.join(&h),
                    (false, None) => normal_exit,
                    (true, Some(h)) => h,
                    (true, None) => before_try,
                };
                if let Some(fb) = finally_body {
                    let _ = self.exec_stmt(fb, &mut combined);
                }
                *env = combined;
                FlowAction::Continue
            }
            "with_statement" => {
                self.mark_line(node);
                let mut body_opt: Option<Node<'a>> = None;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "with_clause" {
                        let mut wc = ch.walk();
                        for item in ch.named_children(&mut wc) {
                            if item.kind() == "with_item" {
                                if let Some(val_n) = item.child_by_field_name("value") {
                                    let _ = self.eval_expr(val_n, env);
                                    // Bind any `as target` identifier to Unknown so stale values don't survive.
                                    self.havoc_py_pattern(val_n, env);
                                    self.note_bound_kind(val_n, env);
                                }
                            }
                        }
                    } else if ch.kind() == "block" {
                        body_opt = Some(ch);
                    }
                }
                if let Some(body) = body_opt {
                    // Model `with` with an exception-suppression edge like `try`: a context
                    // manager's `__exit__` (e.g. `contextlib.suppress`) can swallow an exception
                    // mid-body, leaving variables in `before ⊔ after` with body writes havoced.
                    let pre_body = env.clone();
                    let mut after_body = env.clone();
                    let _ = self.exec_stmt(body, &mut after_body);
                    let mut joined = pre_body.join(&after_body);
                    self.havoc_py_assigned_vars(body, &mut joined);
                    *env = joined;
                }
                FlowAction::Continue
            }
            "for_statement" | "while_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if node.kind() == "for_statement" {
                    let iter_val = node
                        .child_by_field_name("right")
                        .map(|r| self.eval_expr(r, env))
                        .unwrap_or(AbstractValue::Unknown);
                    if let Some(left) = node.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = self.text(left).to_owned();
                            let iter_tainted = iter_val.is_any_tainted();
                            env.vars.insert(name.clone(), iter_val);
                            env.normalized_vars.remove(&name);
                            env.lists.remove(&name);
                            env.maps.remove(&name);
                            if name == "request" && !iter_tainted {
                                env.obj_concrete
                                    .insert("request".to_owned(), checks::KIND_BUILT.to_owned());
                            } else {
                                env.obj_concrete.remove(&name);
                            }
                        } else {
                            self.havoc_py_pattern_with_taint(left, env, iter_val.is_any_tainted());
                        }
                    }
                }
                let pre_loop = env.clone();
                // Sound loop abstraction: havoc all variables assigned in the loop body BEFORE
                // evaluating the body, and suppress dead-branch pruning while inside the loop.
                self.havoc_py_assigned_vars(node, env);
                self.note_bound_kind(node, env);
                if let Some(body) = node.child_by_field_name("body") {
                    self.in_loop_depth = self.in_loop_depth.saturating_add(1);
                    let mut loop_env = env.clone();
                    self.jumps.push(None);
                    let _ = self.exec_stmt(body, &mut loop_env);
                    if let Some(jumped) = self.jumps.pop().flatten() {
                        loop_env = loop_env.join(&jumped);
                    }
                    self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                    *env = pre_loop.join(env).join(&loop_env);
                }
                // Also run any `for`/`while` `else:` clause (runs when the loop finishes without `break`).
                let mut lc = node.walk();
                for ch in node.named_children(&mut lc) {
                    if ch.kind() == "else_clause" {
                        if let Some(eb) = clause_block(ch) {
                            let mut else_env = env.clone();
                            let _ = self.exec_stmt(eb, &mut else_env);
                            *env = env.join(&else_env);
                        }
                    }
                }
                FlowAction::Continue
            }
            "pass_statement" | "comment" => FlowAction::Continue,
            "match_statement" => {
                self.mark_line(node);
                let subject = node
                    .child_by_field_name("subject")
                    .map_or(AbstractValue::Unknown, |s| self.eval_expr(s, env));
                let arms: Vec<Node<'a>> = node
                    .child_by_field_name("body")
                    .map(|b| b.named_children(&mut b.walk()).collect())
                    .unwrap_or_default();
                let arms: Vec<(Node<'a>, Node<'a>)> = arms
                    .into_iter()
                    .filter_map(|arm| Some((arm, arm.child_by_field_name("consequence")?)))
                    .collect();
                if let Some(chosen) = self.constant_match_arm(&subject, &arms) {
                    for (i, (_, block)) in arms.iter().enumerate() {
                        if Some(i) != chosen {
                            self.mark_pruned(*block);
                        }
                    }
                    return match chosen {
                        Some(i) => self.exec_stmt(arms[i].1, env),
                        None => FlowAction::Continue,
                    };
                }
                // Any arm may run: check each on its own copy of the state and join the results.
                // Names bound by the patterns are not modelled.
                self.analysis.incomplete = true;
                let before = env.clone();
                for (_, block) in arms {
                    let mut arm_env = before.clone();
                    if !matches!(self.exec_stmt(block, &mut arm_env), FlowAction::Return) {
                        *env = env.join(&arm_env);
                    }
                }
                FlowAction::Continue
            }
            _ => {
                // Opt-in soundness: any unmodeled statement kind (`match_statement`, `global`,
                // `nonlocal`, `del`, etc.) disables refutation for this function and havocs
                // any assigned identifiers inside.
                self.analysis.incomplete = true;
                self.mark_line(node);
                self.havoc_py_assigned_vars(node, env);
                FlowAction::Continue
            }
        }
    }

    fn havoc_py_pattern(&mut self, node: Node<'a>, env: &mut Env) {
        self.havoc_py_pattern_with_taint(node, env, false);
    }

    fn havoc_py_pattern_with_taint(&mut self, node: Node<'a>, env: &mut Env, rhs_tainted: bool) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 512 {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "as_pattern_target" => {
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        stack.push(ch);
                    }
                }
                "identifier" => {
                    let name = self.text(cur);
                    let next = if rhs_tainted {
                        env.get_var(name).join(&AbstractValue::Tainted)
                    } else {
                        env.get_var(name).join(&AbstractValue::Unknown)
                    };
                    env.vars.insert(name.to_owned(), next);
                    env.normalized_vars.remove(name);
                    env.lists.remove(name);
                    env.maps.remove(name);
                    // Python's lexical scoping means a local binding to `request` shadows
                    // Flask's global `request`; mark it built unless the RHS is tainted.
                    if name == "request" && !rhs_tainted {
                        env.obj_concrete
                            .insert("request".to_owned(), checks::KIND_BUILT.to_owned());
                    } else {
                        env.obj_concrete.remove(name);
                    }
                }
                "pattern_list" | "tuple_pattern" | "list_pattern" | "as_pattern" => {
                    let mut c = cur.walk();
                    for ch in cur.named_children(&mut c) {
                        if cur.kind() == "as_pattern" && ch.kind() != "as_pattern_target" {
                            continue;
                        }
                        stack.push(ch);
                    }
                }
                _ => {}
            }
        }
    }

    fn havoc_py_assigned_vars(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > 4_096 {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "assignment" | "augmented_assignment" | "named_expression" => {
                    if let Some(left) = cur
                        .child_by_field_name("left")
                        .or_else(|| cur.child_by_field_name("name"))
                    {
                        if left.kind() == "identifier" {
                            let name = self.text(left);
                            self.fixed_host_url_vars.remove(name);
                            widen_var(env, name, &AbstractValue::Unknown);
                        } else if matches!(left.kind(), "subscript" | "attribute") {
                            if let Some(root) = root_identifier(left) {
                                let bname = self.text(root);
                                self.fixed_host_url_vars.remove(bname);
                                widen_var(env, bname, &AbstractValue::Unknown);
                            }
                        } else {
                            self.havoc_py_pattern(left, env);
                        }
                    }
                }
                "call" => {
                    // Mutating method calls AND plain calls inside loops/try (e.g.
                    // `parts.append(p)`, `add_arg(cmd, f)`) must widen receivers and identifier
                    // arguments!
                    let mut mname = "";
                    if let Some(func_n) = cur.child_by_field_name("function") {
                        if func_n.kind() == "attribute" {
                            mname = func_n
                                .child_by_field_name("attribute")
                                .map(|n| self.text(n))
                                .unwrap_or("");
                            if let Some(obj) = func_n.child_by_field_name("object") {
                                if let Some(root) = root_identifier(obj) {
                                    let var = self.text(root);
                                    if env.lists.contains_key(var)
                                        || env.maps.contains_key(var)
                                        || matches!(
                                            mname,
                                            "append"
                                                | "extend"
                                                | "insert"
                                                | "pop"
                                                | "remove"
                                                | "clear"
                                                | "update"
                                                | "setdefault"
                                                | "add"
                                                | "discard"
                                        )
                                    {
                                        self.fixed_host_url_vars.remove(var);
                                        widen_var(env, var, &AbstractValue::Unknown);
                                    }
                                }
                            }
                        } else {
                            mname = self.text(func_n);
                        }
                    }
                    if !matches!(
                        mname,
                        "len"
                            | "str"
                            | "int"
                            | "float"
                            | "bool"
                            | "repr"
                            | "type"
                            | "isinstance"
                            | "print"
                    ) {
                        if let Some(args_n) = cur.child_by_field_name("arguments") {
                            let mut names = Vec::new();
                            if collect_all_identifiers(args_n, self.source, &mut names) {
                                self.analysis.incomplete = true;
                            }
                            for aname in names {
                                // A call can't change a string or a number.
                                let fixed = match env.vars.get(&aname) {
                                    Some(
                                        AbstractValue::ConstStr(_)
                                        | AbstractValue::ConstInt(_)
                                        | AbstractValue::ConstBool(_),
                                    ) => true,
                                    // Only text is marked like this.
                                    Some(AbstractValue::Sanitized(m)) => {
                                        m & (super::eval::CWE_MASK_REGEX
                                            | super::url_safety::ONE_SEGMENT)
                                            != 0
                                    }
                                    _ => false,
                                };
                                if env.lists.contains_key(&aname)
                                    || env.maps.contains_key(&aname)
                                    || (env.vars.contains_key(&aname) && !fixed)
                                {
                                    self.fixed_host_url_vars.remove(&aname);
                                    widen_var(env, &aname, &AbstractValue::Unknown);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn exec_if(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.reachable_lines.insert(self.line_of(node));
        // Collect (Option<cond_node>, body_node) for `if`, every `elif_clause`, and `else_clause`.
        let mut branches: Vec<(Option<Node<'a>>, Node<'a>)> = Vec::new();
        let cond = node.child_by_field_name("condition");
        if let Some(cons) = node.child_by_field_name("consequence") {
            branches.push((cond, cons));
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            match ch.kind() {
                "elif_clause" => {
                    let ec = ch.child_by_field_name("condition");
                    if let Some(eb) = ch.child_by_field_name("consequence") {
                        branches.push((ec, eb));
                    }
                }
                "else_clause" => {
                    if let Some(eb) = ch.child_by_field_name("body") {
                        branches.push((None, eb));
                    }
                }
                _ => {}
            }
        }

        // First try constant-condition evaluation along the if/elif/else chain.
        let mut resolved_idx: Option<usize> = None;
        let mut all_prior_false = true;
        for (idx, (cond_opt, _)) in branches.iter().enumerate() {
            match cond_opt {
                Some(cn) => match self.eval_expr(*cn, env) {
                    AbstractValue::ConstBool(true) if all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    AbstractValue::ConstInt(n) if n != 0 && all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => {
                        continue;
                    }
                    AbstractValue::ConstStr(s) if s.is_empty() => {
                        continue;
                    }
                    AbstractValue::ConstStr(_) if all_prior_false => {
                        resolved_idx = Some(idx);
                        break;
                    }
                    _ => {
                        all_prior_false = false;
                        break;
                    }
                },
                None if all_prior_false => {
                    resolved_idx = Some(idx);
                    break;
                }
                None => break,
            }
        }

        if let Some(chosen) = resolved_idx {
            for (idx, (_, body)) in branches.iter().enumerate() {
                if idx != chosen {
                    self.mark_pruned(*body);
                }
            }
            return self.exec_stmt(branches[chosen].1, env);
        }

        if all_prior_false {
            // Every `if`/`elif` was false and there was no `else`.
            for (_, body) in &branches {
                self.mark_pruned(*body);
            }
            return FlowAction::Continue;
        }

        // Unknown condition: run with guard refinement & bounded branch depth.
        if self.branch_depth >= MAX_UNKNOWN_BRANCH_DEPTH {
            self.analysis.incomplete = true;
            let pre = env.clone();
            let mut joined = pre.clone();
            for (idx, (cond_opt, body)) in branches.iter().enumerate() {
                let mut b_env = pre.clone();
                if idx > 0 {
                    if let Some(cn) = cond_opt {
                        let _ = self.eval_expr(*cn, &mut b_env);
                    }
                }
                let _ = self.exec_stmt(*body, &mut b_env);
                joined = joined.join(&b_env);
            }
            *env = joined;
            return FlowAction::Continue;
        }

        self.branch_depth += 1;
        let base = env.clone();
        let mut merged: Option<Env> = None;
        let mut has_else = false;
        let mut fallthrough_env = base.clone();

        for (idx, (cond_opt, body)) in branches.iter().enumerate() {
            // Conditions after the first unknown branch were not evaluated during the
            // constant-folding pass: evaluate them now so walrus assignments (`elif (x := ...)`)
            // and calls inside `elif` conditions take effect in both arm and fallthrough envs!
            if idx > 0 {
                if let Some(cn) = cond_opt {
                    let _ = self.eval_expr(*cn, &mut fallthrough_env);
                }
            }
            let mut arm_env = fallthrough_env.clone();
            if let Some(cn) = cond_opt {
                self.apply_guard_refinements(*cn, true, &mut arm_env);
                self.apply_guard_refinements(*cn, false, &mut fallthrough_env);
            } else {
                has_else = true;
            }
            let act = self.exec_stmt(*body, &mut arm_env);
            let skipped = act == FlowAction::Break
                && !self.jumps.is_empty()
                && super::eval::skips_the_round(node);
            if act != FlowAction::Return && !skipped {
                merged = Some(match merged {
                    Some(prev) => prev.join(&arm_env),
                    None => arm_env,
                });
            }
        }
        self.branch_depth -= 1;

        if !has_else {
            merged = Some(match merged {
                Some(prev) => prev.join(&fallthrough_env),
                None => fallthrough_env,
            });
        }

        match merged {
            Some(m) => {
                *env = m;
                FlowAction::Continue
            }
            // Every branch ends here, some of them only this round of the loop.
            None => FlowAction::Return,
        }
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_PY_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            self.budget_exhausted = true;
            return AbstractValue::Unknown;
        }
        self.eval_depth += 1;
        let res = self.eval_expr_inner(node, env);
        self.eval_depth -= 1;
        self.known_about_read(node, res, env)
    }

    fn eval_expr_inner(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "integer" => self
                .text(node)
                .replace('_', "")
                .parse::<i64>()
                .map(AbstractValue::ConstInt)
                .unwrap_or(AbstractValue::Clean),
            "float" | "none" => AbstractValue::Clean,
            "true" => AbstractValue::ConstBool(true),
            "false" => AbstractValue::ConstBool(false),
            "string" | "concatenated_string" => self.eval_string(node, env),
            "identifier" => {
                let name = self.text(node);
                match name {
                    "request" if self.own_request(name, env) => env.get_var(name),
                    "request" => AbstractValue::Tainted,
                    _ if self.request_alias(name).is_some() => AbstractValue::Tainted,
                    _ => env.get_var(name),
                }
            }
            "attribute" => self.eval_attribute(node, env),
            "subscript" => self.eval_subscript(node, env),
            "list" | "tuple" | "set" | "expression_list" => {
                let mut acc = AbstractValue::Clean;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    acc = acc.join(&self.eval_expr(ch, env));
                }
                acc
            }
            "dictionary" => {
                let mut acc = AbstractValue::Clean;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "pair" {
                        if let Some(v) = ch.child_by_field_name("value") {
                            acc = acc.join(&self.eval_expr(v, env));
                        }
                    }
                }
                acc
            }
            "unary_operator" | "not_operator" => {
                let txt = self.text(node).trim_start();
                let inner = node
                    .child_by_field_name("argument")
                    .or_else(|| node.named_child(0))
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if node.kind() == "not_operator" || txt.starts_with("not ") {
                    match inner {
                        AbstractValue::ConstBool(b) => AbstractValue::ConstBool(!b),
                        AbstractValue::ConstInt(n) => AbstractValue::ConstBool(n == 0),
                        AbstractValue::ConstStr(s) => AbstractValue::ConstBool(s.is_empty()),
                        _ => AbstractValue::Unknown,
                    }
                } else if txt.starts_with('-') {
                    match inner {
                        AbstractValue::ConstInt(n) => n
                            .checked_neg()
                            .map(AbstractValue::ConstInt)
                            .unwrap_or(AbstractValue::Clean),
                        _ => inner,
                    }
                } else if txt.starts_with('~') {
                    // Bitwise NOT is NOT identity; leave as Clean on safe ints, Unknown otherwise.
                    if inner.is_always_safe() {
                        AbstractValue::Clean
                    } else {
                        AbstractValue::Unknown
                    }
                } else {
                    inner
                }
            }
            "binary_operator" | "boolean_operator" | "comparison_operator" => {
                self.eval_py_binary(node, env)
            }
            "conditional_expression" => {
                // Python ternary: `<consequence> if <condition> else <alternative>`
                let mut c = node.walk();
                let children: Vec<Node<'a>> = node.named_children(&mut c).collect();
                if children.len() == 3 {
                    let cond = self.eval_expr(children[1], env);
                    match cond {
                        AbstractValue::ConstBool(true) => self.eval_expr(children[0], env),
                        AbstractValue::ConstBool(false) => self.eval_expr(children[2], env),
                        _ => {
                            let mut env_a = env.clone();
                            let mut env_b = env.clone();
                            self.apply_guard_refinements(children[1], true, &mut env_a);
                            self.apply_guard_refinements(children[1], false, &mut env_b);
                            let a = self.eval_expr(children[0], &mut env_a);
                            let b = self.eval_expr(children[2], &mut env_b);
                            *env = env_a.join(&env_b);
                            a.join(&b)
                        }
                    }
                } else {
                    AbstractValue::Unknown
                }
            }
            "assignment" => self.eval_assignment(node, env),
            "named_expression" => {
                let val = node
                    .child_by_field_name("value")
                    .map(|v| self.eval_expr(v, env))
                    .unwrap_or(AbstractValue::Unknown);
                if let Some(name_n) = node.child_by_field_name("name") {
                    if name_n.kind() == "identifier" {
                        let name = self.text(name_n).to_owned();
                        self.fixed_host_url_vars.remove(&name);
                        env.vars.insert(name.clone(), val.clone());
                        env.normalized_vars.remove(&name);
                        env.lists.remove(&name);
                        env.maps.remove(&name);
                        env.obj_concrete.remove(&name);
                    }
                }
                val
            }
            "augmented_assignment" => {
                let left = node.child_by_field_name("left");
                let right = node.child_by_field_name("right");
                if let (Some(l), Some(r)) = (left, right) {
                    let rhs = self.eval_expr(r, env);
                    if l.kind() == "identifier" {
                        let name = self.text(l).to_owned();
                        self.fixed_host_url_vars.remove(&name);
                        env.normalized_vars.remove(&name);
                        env.note_url_alias(&name, "");
                        if let Some(list_state) = env.lists.get(&name) {
                            let next = list_state.summary().join(&rhs);
                            env.lists
                                .insert(name.clone(), ListState::Opaque(next.clone()));
                            env.vars.remove(&name);
                            return next;
                        }
                        if let Some(map_state) = env.maps.get(&name) {
                            let next = map_state.summary().join(&rhs);
                            env.maps
                                .insert(name.clone(), MapState::Opaque(next.clone()));
                            env.vars.remove(&name);
                            return next;
                        }
                        let cur = env.get_var(&name);
                        let op = node
                            .child_by_field_name("operator")
                            .map(|n| self.text(n).trim_end_matches('='))
                            .unwrap_or("+");
                        let next = addresses::joined_text(op, &cur, &rhs);
                        env.vars.insert(name, next.clone());
                        return next;
                    }
                    // Non-identifier augmented assignment (`d["q"] += t`, `self.x += t`):
                    // widen the root container/variable and disable refutation.
                    if let Some(root) = root_identifier(l) {
                        let bname = self.text(root);
                        self.fixed_host_url_vars.remove(bname);
                        widen_var(env, bname, &rhs);
                    }
                    self.analysis.incomplete = true;
                    rhs
                } else {
                    AbstractValue::Unknown
                }
            }
            "as_pattern" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "await" | "list_splat" | "dictionary_splat" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "slice" | "ellipsis" => AbstractValue::Clean,
            "call" => self.eval_call(node, env),
            "list_comprehension"
            | "set_comprehension"
            | "generator_expression"
            | "dictionary_comprehension" => self.eval_comprehension(node, env),
            "pair" => {
                let mut part = |field: &str| {
                    node.child_by_field_name(field)
                        .map_or(AbstractValue::Unknown, |n| self.eval_expr(n, env))
                };
                let key = part("key");
                key.join(&part("value"))
            }
            _ => {
                // Opt-in soundness: lambdas and any unmodeled
                // expressions disable refutation for this function.
                self.analysis.incomplete = true;
                AbstractValue::Unknown
            }
        }
    }

    fn eval_string(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if node.kind() == "concatenated_string" {
            let mut combined = AbstractValue::ConstStr(String::new());
            let mut cursor = node.walk();
            for ch in node.named_children(&mut cursor) {
                let part = self.eval_string(ch, env);
                combined = eval_binary("+", &combined, &part);
            }
            return combined;
        }
        let raw = self.text(node);
        // Check if this is an f-string with interpolations.
        let mut has_interp = false;
        // `f"{Path(name).stem}.zip"` is still one part of a path.
        let mut one_part = true;
        let mut combined = AbstractValue::ConstStr(String::new());
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            if ch.kind() == "interpolation" {
                has_interp = true;
                if let Some(expr) = ch
                    .child_by_field_name("expression")
                    .or_else(|| ch.named_child(0))
                {
                    let mut v = self.eval_expr(expr, env);
                    if self.is_quoted_without_quotes(node, ch, expr) {
                        v = v.with_sanitized(super::eval::CWE_MASK_XPATHI);
                    }
                    one_part &= matches!(v, AbstractValue::Sanitized(m) if m & super::url_safety::ONE_SEGMENT != 0);
                    combined = addresses::joined_text("+", &combined, &v);
                }
            } else if ch.kind() == "string_content" {
                one_part &= !self.text(ch).contains(['/', '\\']);
                combined = addresses::joined_text(
                    "+",
                    &combined,
                    &AbstractValue::ConstStr(self.text(ch).to_owned()),
                );
            }
        }
        if has_interp {
            return if one_part {
                combined.with_sanitized(super::url_safety::ONE_SEGMENT)
            } else {
                combined
            };
        }
        parse_python_string(raw)
            .map(AbstractValue::ConstStr)
            .unwrap_or(AbstractValue::Clean)
    }

    /// `f"//a[@b='{x.replace("'", "")}']"`: XPath has no escapes, so without a quote the value
    /// stays inside its string.
    fn is_quoted_without_quotes(&self, text: Node<'a>, part: Node<'a>, expr: Node<'a>) -> bool {
        let Some((_, call)) = self.text(expr).rsplit_once(".replace(") else {
            return false;
        };
        let args = expr.child_by_field_name("arguments");
        let arg = |i| {
            args.and_then(|a| a.named_child(i))
                .and_then(|n| super::frameworks::literal_text(self.text(n)))
        };
        // The text must end with this call, not hold it somewhere inside.
        let last = args.is_some_and(|a| self.text(a).len() == call.len() + 1);
        if !last || arg(0).as_deref() != Some("'") || arg(1).is_none_or(|t| t.contains('\'')) {
            return false;
        }
        let mut c = text.walk();
        let before: String = text
            .named_children(&mut c)
            .take_while(|n| n.id() != part.id())
            .filter(|n| n.kind() == "string_content")
            .map(|n| self.text(n))
            .collect();
        let after = &self.source[part.end_byte()..text.end_byte()];
        before.ends_with('\'')
            && before.matches('\'').count() % 2 == 1
            && !before.contains('"')
            && after.trim_start_matches('\\').starts_with('\'')
    }

    fn eval_attribute(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let obj = node.child_by_field_name("object");
        let attr = node
            .child_by_field_name("attribute")
            .map(|n| self.text(n))
            .unwrap_or("");
        // Standard Flask/Django/FastAPI request attributes (including Django `request.FILES`).
        let obj_txt = obj.map(|o| self.text(o)).unwrap_or("");
        let alias = self.request_alias(obj_txt);
        let obj_txt = alias.as_deref().unwrap_or(obj_txt);
        let own = self.own_request(obj_txt, env);
        if self.http_handler && obj_txt == "self" && matches!(attr, "path" | "headers") {
            return AbstractValue::Tainted.with_sanitized(super::eval::RAW_HEADER);
        }
        // `Path(p).suffix` holds no separator and is never `..`.
        if matches!(attr, "suffix" | "suffixes") {
            if let Some(path) = obj.filter(|o| self.is_pathlib_path(*o, env)) {
                return self.eval_expr(path, env).with_sanitized(CWE_MASK_PATH);
            }
        }
        // `Path(p).name` is one part of a path, as `os.path.basename`.
        if matches!(attr, "name" | "stem") {
            if let Some(path) = obj.filter(|o| self.is_pathlib_path(*o, env)) {
                let whole = self.eval_expr(path, env);
                return whole.with_sanitized(super::url_safety::ONE_SEGMENT);
            }
        }
        if self.fixed_route && attr == "path" && matches!(obj_txt, "request" | "flask.request") {
            return AbstractValue::Clean;
        }
        if !own
            && (obj_txt == "request" || obj_txt == "req" || obj_txt.ends_with(".request"))
            && matches!(
                attr,
                "args"
                    | "form"
                    | "cookies"
                    | "headers"
                    | "values"
                    | "json"
                    | "data"
                    | "files"
                    | "FILES"
                    | "query_string"
                    | "full_path"
                    | "path"
                    | "GET"
                    | "POST"
                    | "COOKIES"
                    | "META"
                    | "body"
            )
        {
            return AbstractValue::Tainted;
        }
        if !own
            && (super::frameworks::python::is_py_framework_source_attr(self.text(node))
                || alias.as_ref().is_some_and(|a| {
                    super::frameworks::python::is_py_framework_source_attr(&format!("{a}.{attr}"))
                }))
        {
            return AbstractValue::Tainted;
        }
        if matches!(attr, "cleaned_data" | "validated_data")
            && self
                .imports
                .iter()
                .any(|i| i.contains("django") || i.contains("rest_framework"))
        {
            return addresses::form_input();
        }
        if !own && self.is_server_value(obj_txt, attr) {
            return AbstractValue::Unknown;
        }
        // Known read-only OS/path separator constants only; never blanket-mark all uppercase
        // attributes (e.g. `req.GET`, `request.FILES`) or arbitrary `os.*`/`sys.*` (`sys.stdin`) Clean.
        if obj_txt == "os"
            && matches!(
                attr,
                "sep" | "altsep" | "pathsep" | "linesep" | "curdir" | "pardir"
            )
        {
            return AbstractValue::Clean;
        }
        if let Some(o) = obj {
            // Evaluate call objects too: `cur.execute(q).rowcount` still runs `q`.
            let v = self.eval_expr(o, env);
            if matches!(attr, "hostname" | "netloc") && o.kind() == "call" {
                let parser = o
                    .child_by_field_name("function")
                    .map_or("", |f| self.text(f));
                let url = o
                    .child_by_field_name("arguments")
                    .and_then(|al| al.named_child(0))
                    .map(|arg| self.eval_expr(arg, env));
                if let (Some("urlparse" | "urlsplit"), Some(AbstractValue::ConstStr(url))) =
                    (parser.rsplit('.').next(), url)
                {
                    if let Some(host) = super::url_safety::constant_host(&url) {
                        return AbstractValue::ConstStr(host);
                    }
                }
            }
            let unrelated = matches!(attr, "rowcount" | "lastrowid" | "status_code");
            if v.is_any_tainted() && !unrelated && !responses::is_record(&v) {
                return v;
            }
        }
        AbstractValue::Unknown
    }

    /// `[f(x) for x in xs if c]` and friends: the variables live only inside, so they are bound
    /// on a cloned env. The result carries taint but never proves anything safe.
    fn eval_comprehension(&mut self, node: Node<'a>, env: &Env) -> AbstractValue {
        self.analysis.incomplete = true;
        let mut inner = env.clone();
        self.in_loop_depth = self.in_loop_depth.saturating_add(1);
        let mut c = node.walk();
        for clause in node.named_children(&mut c) {
            match clause.kind() {
                "for_in_clause" => {
                    let iterable = clause
                        .child_by_field_name("right")
                        .map(|r| self.eval_expr(r, &mut inner))
                        .unwrap_or(AbstractValue::Unknown);
                    if let Some(left) = clause.child_by_field_name("left") {
                        self.havoc_py_pattern(left, &mut inner);
                        let mut names = Vec::new();
                        collect_all_identifiers(left, self.source, &mut names);
                        for name in names {
                            let element = if iterable.is_any_tainted() {
                                iterable.clone()
                            } else {
                                AbstractValue::Unknown
                            };
                            inner.vars.insert(name, element);
                        }
                    }
                }
                "if_clause" => {
                    if let Some(cond) = clause.named_child(0) {
                        let _ = self.eval_expr(cond, &mut inner);
                        self.apply_guard_refinements(cond, true, &mut inner);
                    }
                }
                _ => {}
            }
        }
        let value = node
            .child_by_field_name("body")
            .map(|body| self.eval_expr(body, &mut inner))
            .unwrap_or(AbstractValue::Unknown);
        self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
        if value.is_any_tainted() {
            value
        } else {
            AbstractValue::Unknown
        }
    }

    fn eval_subscript(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(val_n) = node.child_by_field_name("value") else {
            return AbstractValue::Unknown;
        };
        let sub_n = node.child_by_field_name("subscript");
        let base_val = self.eval_expr(val_n, env);
        if let Some(mask) = self.last_path_part(val_n) {
            if sub_n.is_some_and(|s| matches!(self.text(s), "1" | "-1")) {
                return base_val.with_sanitized(mask);
            }
        }
        if sub_n.is_some_and(|s| self.text(s) == "-1") && self.is_split_at_dots(val_n) {
            return base_val.with_sanitized(super::url_safety::NO_PARENT_STEP);
        }

        // String/list slicing: `x[start:stop]`
        if let Some(sn) = sub_n {
            if sn.kind() == "slice" {
                if let AbstractValue::ConstStr(s) = &base_val {
                    let chars: Vec<char> = s.chars().collect();
                    let len = chars.len() as i64;
                    let txt = self.text(sn);
                    let parts: Vec<&str> = txt.split(':').collect();
                    if parts.len() == 2 {
                        let start = if parts[0].trim().is_empty() {
                            0
                        } else if let Ok(n) = parts[0].trim().parse::<i64>() {
                            if n < 0 {
                                (len + n).max(0)
                            } else {
                                n.min(len)
                            }
                        } else {
                            return AbstractValue::Clean;
                        };
                        let end = if parts[1].trim().is_empty() {
                            len
                        } else if let Ok(n) = parts[1].trim().parse::<i64>() {
                            if n < 0 {
                                (len + n).max(0)
                            } else {
                                n.min(len)
                            }
                        } else {
                            return AbstractValue::Clean;
                        };
                        if start <= end {
                            let sliced: String =
                                chars[start as usize..end as usize].iter().collect();
                            return AbstractValue::ConstStr(sliced);
                        }
                    }
                    return AbstractValue::Clean;
                }
                return super::url_safety::without_origin(base_val);
            }

            let idx_val = self.eval_expr(sn, env);
            if val_n.kind() == "identifier" {
                let name = self.text(val_n);
                // If `vars` holds a non-safe value (e.g. from another branch where `ids` was
                // tainted/unknown), let `vars` win over any stale container state!
                if let Some(vv) = env.vars.get(name) {
                    if !vv.is_always_safe() {
                        return vv.clone();
                    }
                }
                if let Some(list_st) = env.lists.get(name) {
                    return match list_st {
                        ListState::Known(items) => {
                            if let Some(i) = idx_val.as_const_int() {
                                let pos = if i < 0 { items.len() as i64 + i } else { i };
                                if pos >= 0 && (pos as usize) < items.len() {
                                    return items[pos as usize].clone();
                                }
                            }
                            if items.is_empty() {
                                AbstractValue::Unknown
                            } else {
                                list_st.summary()
                            }
                        }
                        ListState::Opaque(v) => v.clone(),
                    };
                }
                if let Some(map_st) = env.maps.get(name) {
                    return match map_st {
                        MapState::Known(entries) => {
                            if let Some(k) = idx_val.as_const_str() {
                                return entries.get(&k).cloned().unwrap_or(AbstractValue::Unknown);
                            }
                            if entries.is_empty() {
                                AbstractValue::Unknown
                            } else {
                                map_st.summary()
                            }
                        }
                        MapState::Opaque(v) => v.clone(),
                    };
                }
            }
            if let (AbstractValue::ConstStr(s), Some(i)) = (&base_val, idx_val.as_const_int()) {
                let chars: Vec<char> = s.chars().collect();
                let pos = if i < 0 { chars.len() as i64 + i } else { i };
                if pos >= 0 && (pos as usize) < chars.len() {
                    return AbstractValue::ConstStr(chars[pos as usize].to_string());
                }
            }
        }
        base_val
    }

    fn eval_py_binary(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let mut c = node.walk();
        let all: Vec<Node<'a>> = node.children(&mut c).collect();
        if node.kind() == "comparison_operator" {
            // Handle `a in b`, `a not in b`, `a == b`, `a < b`, etc.
            let named: Vec<Node<'a>> = all.iter().copied().filter(|n| n.is_named()).collect();
            if named.len() == 2 {
                let l = self.eval_expr(named[0], env);
                let r = self.eval_expr(named[1], env);
                let full = self.text(node);
                let ltxt = self.text(named[0]);
                let rtxt = self.text(named[1]);
                let mid = full
                    .strip_prefix(ltxt)
                    .and_then(|s| s.strip_suffix(rtxt))
                    .unwrap_or("")
                    .trim();
                if mid == "in" || mid == "not in" {
                    if let (AbstractValue::ConstStr(needle), AbstractValue::ConstStr(hay)) =
                        (&l, &r)
                    {
                        let found = hay.contains(needle.as_str());
                        return AbstractValue::ConstBool(if mid == "in" { found } else { !found });
                    }
                    return AbstractValue::Unknown;
                }
                if mid == "is" || mid == "is not" {
                    let eq = match (&l, &r) {
                        (AbstractValue::ConstBool(a), AbstractValue::ConstBool(b)) => Some(a == b),
                        _ if named[0].kind() == "none" && named[1].kind() == "none" => Some(true),
                        _ => None,
                    };
                    return match eq {
                        Some(same) => {
                            AbstractValue::ConstBool(if mid == "is" { same } else { !same })
                        }
                        None => AbstractValue::Unknown,
                    };
                }
                return eval_binary(mid, &l, &r);
            }
            return AbstractValue::Unknown;
        }
        let Some(left_n) = node.child_by_field_name("left") else {
            return AbstractValue::Unknown;
        };
        let Some(right_n) = node.child_by_field_name("right") else {
            return AbstractValue::Unknown;
        };
        let op = node
            .child_by_field_name("operator")
            .map(|n| self.text(n))
            .unwrap_or("");
        let l = self.eval_expr(left_n, env);
        // Short-circuit `and` / `or` must NOT unconditionally strong-update `env` via RHS walrus
        // assignments (`name or (name := "anon")`): evaluate RHS on a cloned env and join!
        if op == "and" {
            return match &l {
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => l,
                AbstractValue::ConstStr(s) if s.is_empty() => l,
                AbstractValue::ConstBool(true)
                | AbstractValue::ConstInt(_)
                | AbstractValue::ConstStr(_) => self.eval_expr(right_n, env),
                _ => {
                    let mut rhs_env = env.clone();
                    let r = self.eval_expr(right_n, &mut rhs_env);
                    *env = env.join(&rhs_env);
                    l.join(&r)
                }
            };
        }
        if op == "or" {
            return match &l {
                AbstractValue::ConstBool(true) => l,
                AbstractValue::ConstInt(n) if *n != 0 => l,
                AbstractValue::ConstStr(s) if !s.is_empty() => l,
                AbstractValue::ConstBool(false) | AbstractValue::ConstInt(0) => {
                    self.eval_expr(right_n, env)
                }
                AbstractValue::ConstStr(s) if s.is_empty() => self.eval_expr(right_n, env),
                _ => {
                    let mut rhs_env = env.clone();
                    let r = self.eval_expr(right_n, &mut rhs_env);
                    *env = env.join(&rhs_env);
                    l.join(&r)
                }
            };
        }
        let r = self.eval_expr(right_n, env);
        match op {
            "**" => match (l.as_const_int(), r.as_const_int()) {
                (Some(a), Some(b)) if (0..=30).contains(&b) => i32::try_from(a)
                    .ok()
                    .and_then(|x| x.checked_pow(b as u32))
                    .map(|r| AbstractValue::ConstInt(i64::from(r)))
                    .unwrap_or(AbstractValue::Clean),
                _ => l.join(&r),
            },
            // Python `/` is true floating-point division (7/2 == 3.5, never int 3).
            "/" => {
                if l.is_always_safe() && r.is_always_safe() {
                    AbstractValue::Clean
                } else {
                    // `FOLDER / Path(name).name`
                    let parts = [l, r];
                    super::url_safety::joined_path(&parts)
                        .unwrap_or_else(|| parts[0].join(&parts[1]))
                }
            }
            "//" => match (l.as_const_int(), r.as_const_int()) {
                (Some(a), Some(b)) if b > 0 => AbstractValue::ConstInt(a.div_euclid(b)),
                _ if l.is_always_safe() && r.is_always_safe() => AbstractValue::Clean,
                _ => l.join(&r),
            },
            "%" => {
                // Python printf-style string interpolation: `"SELECT %s" % param`
                if matches!(l, AbstractValue::ConstStr(_))
                    || l.is_any_tainted()
                    || r.is_any_tainted()
                {
                    return super::url_safety::eval_format(&l, &[r]);
                }
                eval_binary("%", &l, &r)
            }
            _ => addresses::joined_text(op, &l, &r),
        }
    }

    fn eval_assignment(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let target = node
            .child_by_field_name("left")
            .filter(|l| l.kind() == "identifier");
        let kind = match (target, node.child_by_field_name("right")) {
            (Some(_), Some(right)) => self.value_kind(right, env),
            _ => None,
        };
        let value = self.eval_assigned(node, env);
        self.check_random_target(node, env);
        self.name_last_path_part(node, env);
        if let Some(target) = target {
            let name = self.text(target);
            match kind {
                Some(kind) => {
                    env.obj_concrete.insert(name.to_owned(), kind);
                }
                None if name == "request" && !value.is_any_tainted() => {
                    env.obj_concrete
                        .insert("request".to_owned(), checks::KIND_BUILT.to_owned());
                }
                None => {
                    env.obj_concrete.remove(name);
                }
            }
        }
        value
    }

    /// What a new variable holds: an object of a project class, or parsed JSON from the client.
    fn value_kind(&mut self, node: Node<'a>, env: &mut Env) -> Option<String> {
        if node.kind() == "identifier" {
            return env.obj_concrete.get(self.text(node)).cloned();
        }
        if self.is_client_json(node, env) {
            return Some(KIND_JSON.to_owned());
        }
        if let Some(kind) = self.checked_kind(node, env) {
            return Some(kind);
        }
        let func = node
            .child_by_field_name("function")
            .filter(|_| node.kind() == "call")
            .map(|f| self.text(f))?;
        if func.ends_with(".get_template") {
            return Some(KIND_TEMPLATE.to_owned());
        }
        if self.module.classes.contains(func) {
            return Some(format!("{LOCAL_CLASS_PREFIX}{func}"));
        }
        let full = self.resolve_imported_prefix(func);
        let (module, class) = full.rsplit_once('.')?;
        let found = project_module(self.root, self.current_rel, module)?;
        found.classes.contains(class).then_some(full)
    }

    /// JSON sent by the client: `request.json["a"]`, `json.loads(request.args["a"])`. Unlike a
    /// query argument it can be a dict or a list.
    fn is_client_json(&mut self, node: Node<'a>, env: &mut Env) -> bool {
        match node.kind() {
            "identifier" => {
                let name = self.text(node);
                env.obj_concrete.get(name).is_some_and(|k| k == KIND_JSON)
                    && carries_input(&env.get_var(name))
            }
            "subscript" => node
                .child_by_field_name("value")
                .is_some_and(|v| self.is_client_json(v, env)),
            "attribute" => matches!(self.text(node), "request.json" | "flask.request.json"),
            "call" => {
                let Some(func) = node.child_by_field_name("function") else {
                    return false;
                };
                let name = self.text(func);
                if matches!(name, "request.get_json" | "flask.request.get_json") {
                    return true;
                }
                if self.resolve_imported_prefix(name) == "json.loads" {
                    return node
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                        .is_some_and(|a| carries_input(&self.eval_expr(a, env)));
                }
                name.ends_with(".get")
                    && func
                        .child_by_field_name("object")
                        .is_some_and(|o| self.is_client_json(o, env))
            }
            _ => false,
        }
    }

    /// Client JSON used as a whole filter or as a value in one can hold operators (`{"$ne": ""}`).
    /// `$eq` takes its value literally.
    fn filter_takes_client_json(&mut self, node: Node<'a>, env: &mut Env, depth: u8) -> bool {
        if node.kind() != "dictionary" || depth > 8 {
            return self.is_client_json(node, env);
        }
        let mut c = node.walk();
        let pairs: Vec<Node<'a>> = node.named_children(&mut c).collect();
        pairs.into_iter().any(|pair| {
            let key = pair.child_by_field_name("key").map_or("", |k| self.text(k));
            key.trim_matches(['"', '\'']) != "$eq"
                && pair
                    .child_by_field_name("value")
                    .is_some_and(|v| self.filter_takes_client_json(v, env, depth + 1))
        })
    }

    /// Runs a function or method of this file with the given argument values. `None` when it isn't
    /// known or the budget is spent.
    fn call_helper(
        &mut self,
        key: &str,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
    ) -> Option<AbstractValue> {
        let def = *self.module.functions.get(key)?;
        let body = def.child_by_field_name("body")?;
        if self.helper_depth >= MAX_HELPER_DEPTH || self.helper_steps == 0 {
            return None;
        }
        let mut env = Env::default();
        for (name, value) in self.constants {
            env.vars
                .insert(name.clone(), AbstractValue::ConstStr(value.clone()));
        }
        let mut next = pos.iter();
        let mut bound_all = true;
        let mut safe_varargs: Option<String> = None;
        if let Some(params) = def.child_by_field_name("parameters") {
            let mut c = params.walk();
            for (i, p) in params.named_children(&mut c).enumerate() {
                let name = p
                    .child_by_field_name("name")
                    .or_else(|| {
                        (p.kind() == "typed_parameter")
                            .then(|| p.named_child(0))
                            .flatten()
                    })
                    .unwrap_or(p);
                let name = self.text(name);
                if i == 0 && key.contains('.') {
                    env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                    continue;
                }
                if name.starts_with('*') {
                    bound_all = false;
                    let trimmed = name.trim_start_matches('*');
                    if !name.starts_with("**") {
                        if let Some(AbstractValue::ConstStr(prog)) = next.as_slice().first() {
                            if !crate::verifier::frameworks::runs_its_arguments(prog) {
                                safe_varargs = Some(trimmed.to_owned());
                            }
                        }
                    }
                    let all = pos
                        .iter()
                        .chain(kw.values())
                        .fold(AbstractValue::Unknown, |a, b| a.join(b));
                    env.vars.insert(trimmed.to_owned(), all);
                    continue;
                }
                let value = match next.next().or_else(|| kw.get(name)) {
                    Some(v) => v.clone(),
                    None => p
                        .child_by_field_name("value")
                        .map_or(AbstractValue::Unknown, |d| self.eval_py_literal_only(d, 0)),
                };
                env.vars.insert(name.to_owned(), value);
            }
        }
        let caller = std::mem::take(&mut self.analysis);
        let bindings = self.import_bindings.clone();
        let prev_class = std::mem::replace(
            &mut self.class,
            key.split_once('.')
                .map(|(cls, _)| cls.to_owned())
                .unwrap_or_default(),
        );
        let urls = std::mem::take(&mut self.fixed_host_url_vars);
        let parsers = std::mem::take(&mut self.safe_xml_parsers);
        let safe_argvs = std::mem::take(&mut self.safe_argv_list_vars);
        let safe_tuples = std::mem::take(&mut self.safe_argv_tuple_vars);
        if let Some(vname) = safe_varargs {
            self.safe_argv_tuple_vars.insert(vname);
        }
        let returned = self.returned.take();
        let flags = (
            self.branch_depth,
            self.in_loop_depth,
            self.budget_exhausted,
            self.steps,
        );
        let start = MAX_PY_STEPS - MAX_HELPER_STEPS.min(self.helper_steps);
        (self.branch_depth, self.in_loop_depth, self.steps) = (0, 0, start);
        self.helper_depth += 1;

        let end = self.exec_stmt(body, &mut env);

        let finished = end == FlowAction::Return && !self.budget_exhausted;
        self.helper_depth -= 1;
        self.helper_steps = self.helper_steps.saturating_sub(self.steps - start);
        (
            self.branch_depth,
            self.in_loop_depth,
            self.budget_exhausted,
            self.steps,
        ) = flags;
        self.class = prev_class;
        self.import_bindings = bindings;
        self.fixed_host_url_vars = urls;
        self.safe_xml_parsers = parsers;
        self.safe_argv_list_vars = safe_argvs;
        self.safe_argv_tuple_vars = safe_tuples;
        let result =
            std::mem::replace(&mut self.returned, returned).unwrap_or(AbstractValue::Clean);
        let result = if end == FlowAction::Return {
            result
        } else {
            result.join(&AbstractValue::Clean)
        };
        let inner = std::mem::replace(&mut self.analysis, caller);
        self.analysis.detected_sinks.extend(inner.detected_sinks);
        if result.is_any_tainted() || (bound_all && !inner.incomplete) {
            return Some(result);
        }
        let guess = self.guess_result(pos.iter().chain(kw.values()));
        Some(if finished {
            addresses::keep_origin(guess, &result)
        } else {
            guess
        })
    }

    /// The value returned by a function or method of another project file, while also recording
    /// any security sinks triggered inside the callee when tainted input reaches it across files.
    fn call_project_helper(
        &mut self,
        dotted: &str,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        call_line: u64,
    ) -> Option<AbstractValue> {
        if self.helper_depth >= MAX_HELPER_DEPTH || self.helper_steps == 0 {
            return None;
        }
        let (rest, last) = dotted.rsplit_once('.')?;
        let (found, key) = match project_module(self.root, self.current_rel, rest) {
            Some(found) => (found, last.to_owned()),
            None => {
                let (module, class) = rest.rsplit_once('.')?;
                (
                    project_module(self.root, self.current_rel, module)?,
                    format!("{class}.{last}"),
                )
            }
        };
        if !found.functions.contains_key(&key) {
            return None;
        }
        let origin = self
            .entry_origin
            .clone()
            .unwrap_or_else(|| (self.current_rel.to_owned(), call_line));
        let info = found.info();
        let mut ev = PyEvaluator::new(
            &found.source,
            &info,
            self.root,
            &found.rel_path,
            self.called_sinks,
        );
        ev.entry_origin = Some(origin.clone());
        ev.helper_depth = self.helper_depth;
        ev.helper_steps = self.helper_steps;
        ev.fixed_route = self.fixed_route;
        let value = ev.call_helper(&key, pos, kw);
        if let Some(collector) = self.called_sinks {
            collector.note_sinks(
                &found.path,
                &ev.analysis.detected_sinks,
                &origin.0,
                origin.1,
            );
        }
        // Reading the file costs too, so a call never comes for free.
        self.helper_steps = ev.helper_steps.saturating_sub(50);
        value
    }

    /// Resolves a module-level singleton instance (`service = UserService()`) or `self.<attr>`
    /// initialized in `__init__` (`self.repo = UserRepo()` or typed DI `def __init__(self, repo: UserRepo)`)
    /// to its concrete class key.
    fn resolve_instance_class(&self, obj_txt: &str) -> Option<String> {
        let mut init_node: Option<Node<'a>> = None;
        let rhs_node = if let Some(attr) = obj_txt.strip_prefix("self.") {
            if self.class.is_empty() || attr.contains('.') {
                return None;
            }
            let init = *self
                .module
                .functions
                .get(&format!("{}.__init__", self.class))?;
            init_node = Some(init);
            let target = format!("self.{attr}");
            let mut stack = vec![init];
            let mut found_rhs = None;
            while let Some(cur) = stack.pop() {
                if cur.kind() == "assignment"
                    && cur
                        .child_by_field_name("left")
                        .is_some_and(|l| self.text(l).trim() == target)
                {
                    found_rhs = cur.child_by_field_name("right");
                    break;
                }
                let mut c = cur.walk();
                for ch in cur.named_children(&mut c) {
                    stack.push(ch);
                }
            }
            found_rhs?
        } else {
            *self.module.values.get(obj_txt)?
        };
        let callee_raw: &str = if rhs_node.kind() == "call" {
            self.text(rhs_node.child_by_field_name("function")?).trim()
        } else if rhs_node.kind() == "identifier" {
            let param_name = self.text(rhs_node).trim();
            let init = init_node?;
            let params = init.child_by_field_name("parameters")?;
            let mut found_ty: Option<&str> = None;
            let mut c = params.walk();
            for p in params.named_children(&mut c) {
                if matches!(p.kind(), "typed_parameter" | "typed_default_parameter") {
                    let pname = p
                        .child_by_field_name("name")
                        .or_else(|| p.named_child(0))
                        .map(|n| self.text(n).trim())
                        .unwrap_or("");
                    if pname == param_name {
                        if let Some(ty) = p.child_by_field_name("type") {
                            found_ty = Some(self.text(ty).trim().trim_matches(['"', '\'']));
                            break;
                        }
                    }
                }
            }
            found_ty?
        } else {
            return None;
        };
        if self.module.classes.contains(callee_raw) {
            return Some(format!("{LOCAL_CLASS_PREFIX}{callee_raw}"));
        }
        let full = self.resolve_imported_prefix(callee_raw);
        let (module, class) = full.rsplit_once('.')?;
        let found = project_module(self.root, self.current_rel, module)?;
        found.classes.contains(class).then_some(full)
    }

    /// Follows a call into the project's own code.
    #[allow(clippy::too_many_arguments)]
    fn follow_call(
        &mut self,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        env: &Env,
        call_line: u64,
    ) -> Option<AbstractValue> {
        if obj_txt.is_empty() && self.file_defined_fns.contains(func_txt) {
            return self.call_helper(func_txt, pos, kw);
        }
        if obj_txt == "self" && !self.class.is_empty() {
            // A subclass may have its own version, so this proves nothing safe.
            let value = self.call_helper(&format!("{}.{mname}", self.class), pos, kw)?;
            return Some(if value.is_any_tainted() {
                value
            } else {
                AbstractValue::Unknown
            });
        }
        match env.obj_concrete.get(obj_txt).map(String::as_str) {
            Some(kind) if kind.starts_with('\0') => None,
            Some(class) => match class.strip_prefix(LOCAL_CLASS_PREFIX) {
                Some(class) => self.call_helper(&format!("{class}.{mname}"), pos, kw),
                None => self.call_project_helper(&format!("{class}.{mname}"), pos, kw, call_line),
            },
            None if env.vars.contains_key(obj_txt) => None,
            None => {
                if let Some(class) = self.resolve_instance_class(obj_txt) {
                    return match class.strip_prefix(LOCAL_CLASS_PREFIX) {
                        Some(c) => self.call_helper(&format!("{c}.{mname}"), pos, kw),
                        None => self.call_project_helper(
                            &format!("{class}.{mname}"),
                            pos,
                            kw,
                            call_line,
                        ),
                    };
                }
                let full = self.resolve_imported_prefix(func_txt);
                let bound = func_txt.split('.').next().unwrap_or(func_txt);
                self.import_bindings
                    .contains_key(bound)
                    .then(|| self.call_project_helper(&full, pos, kw, call_line))?
            }
        }
    }

    /// True only when the expression itself IS a path normalization call (never
    /// `os.path.join(os.path.realpath(BASE), raw)` where the outer expression is unnormalized!),
    /// or a call of a function that does nothing but return one.
    fn is_normalizing_call(&self, node: Node<'a>, depth: u8) -> bool {
        let Some(func) = node
            .child_by_field_name("function")
            .filter(|_| node.kind() == "call")
        else {
            return false;
        };
        let name = self.text(func).trim();
        if let Some(def) = self.module.functions.get(name).filter(|_| depth == 0) {
            let only = def
                .child_by_field_name("body")
                .filter(|b| b.named_child_count() == 1)
                .and_then(|b| b.named_child(0))
                .filter(|s| s.kind() == "return_statement")
                .and_then(|s| s.named_child(0));
            return only.is_some_and(|e| self.is_normalizing_call(e, 1));
        }
        matches!(
            name,
            "os.path.realpath"
                | "realpath"
                | "os.path.normpath"
                | "normpath"
                | "os.path.abspath"
                | "abspath"
        ) || (func.kind() == "attribute"
            && func.child_by_field_name("attribute").map(|n| self.text(n)) == Some("resolve"))
    }

    fn eval_assigned(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(left) = node.child_by_field_name("left") else {
            return AbstractValue::Unknown;
        };
        let Some(right) = node.child_by_field_name("right") else {
            return AbstractValue::Unknown;
        };

        // List literal assignment: `xs = ['a', param, 'b']`
        if left.kind() == "identifier" && right.kind() == "list" {
            let name = self.text(left).to_owned();
            self.fixed_host_url_vars.remove(&name);
            let first_safe_prog = right.named_child(0).is_some_and(|ch| {
                let first_txt = self.text(ch).trim();
                crate::verifier::frameworks::literal_text(first_txt)
                    .is_some_and(|prog| !crate::verifier::frameworks::runs_its_arguments(&prog))
                    || first_txt
                        .strip_prefix('*')
                        .map(str::trim)
                        .is_some_and(|v| self.safe_argv_list_vars.contains(v))
            });
            if first_safe_prog {
                self.safe_argv_list_vars.insert(name.clone());
            } else {
                self.safe_argv_list_vars.remove(&name);
                self.safe_argv_tuple_vars.remove(&name);
            }
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let mut items = Vec::new();
            let mut overflow = false;
            let mut overflow_val = AbstractValue::Clean;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                let v = self.eval_expr(ch, env);
                if items.len() < MAX_LIST_SLOTS {
                    items.push(v);
                } else {
                    overflow = true;
                    overflow_val = overflow_val.join(&v);
                }
            }
            self.widen_aliased_containers(&aliased, env);
            if overflow {
                self.analysis.incomplete = true;
                let summary = items
                    .iter()
                    .fold(overflow_val.join(&AbstractValue::Unknown), |a, b| a.join(b));
                env.lists
                    .insert(name.clone(), ListState::Opaque(summary.clone()));
                env.vars.remove(&name);
                env.normalized_vars.remove(&name);
                return summary;
            }
            let summary = ListState::Known(items.clone()).summary();
            env.lists.insert(name.clone(), ListState::Known(items));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return summary;
        }

        // Dict literal assignment: `d = {'k': 'v'}`
        if left.kind() == "identifier" && right.kind() == "dictionary" {
            let name = self.text(left).to_owned();
            self.fixed_host_url_vars.remove(&name);
            self.safe_argv_list_vars.remove(&name);
            self.safe_argv_tuple_vars.remove(&name);
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let mut map = HashMap::new();
            let mut opaque_val: Option<AbstractValue> = None;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                if ch.kind() == "pair" {
                    if let (Some(kn), Some(vn)) = (
                        ch.child_by_field_name("key"),
                        ch.child_by_field_name("value"),
                    ) {
                        let kv = self.eval_expr(kn, env);
                        let vv = self.eval_expr(vn, env);
                        if let Some(ks) = kv.as_const_str() {
                            map.insert(ks, vv);
                        } else {
                            let next = vv.join(&AbstractValue::Unknown);
                            opaque_val = Some(match opaque_val {
                                Some(prev) => prev.join(&next),
                                None => next,
                            });
                        }
                    }
                } else {
                    // `**splat` or unmodeled dict entry -> widen to Opaque(Unknown ⊔ splat).
                    let sv = self.eval_expr(ch, env).join(&AbstractValue::Unknown);
                    opaque_val = Some(match opaque_val {
                        Some(prev) => prev.join(&sv),
                        None => sv,
                    });
                }
            }
            self.widen_aliased_containers(&aliased, env);
            if let Some(ov) = opaque_val {
                let merged = map.values().fold(ov, |a, b| a.join(b));
                env.maps
                    .insert(name.clone(), MapState::Opaque(merged.clone()));
                env.vars.remove(&name);
                env.normalized_vars.remove(&name);
                return merged;
            }
            let summary = MapState::Known(map.clone()).summary();
            env.maps.insert(name.clone(), MapState::Known(map));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return summary;
        }

        // `conf = configparser.ConfigParser()`: values are tracked by section and key.
        if left.kind() == "identifier"
            && matches!(
                self.text(right),
                "configparser.ConfigParser()"
                    | "configparser.RawConfigParser()"
                    | "ConfigParser()"
                    | "RawConfigParser()"
            )
        {
            let name = self.text(left).to_owned();
            self.fixed_host_url_vars.remove(&name);
            self.safe_argv_list_vars.remove(&name);
            self.safe_argv_tuple_vars.remove(&name);
            let marker = HashMap::from([(CONFIG_MARKER.to_owned(), AbstractValue::Clean)]);
            env.maps.insert(name.clone(), MapState::Known(marker));
            env.vars.remove(&name);
            env.lists.remove(&name);
            env.normalized_vars.remove(&name);
            return AbstractValue::Unknown;
        }

        // Track safe XMLParser: `parser = lxml.etree.XMLParser(resolve_entities=False)`
        if left.kind() == "identifier" && right.kind() == "call" {
            let rtxt = self.text(right);
            if rtxt.contains("XMLParser") && rtxt.contains("resolve_entities=False") {
                self.safe_xml_parsers.insert(self.text(left).to_owned());
            }
        }

        // Subscript assignment: `d[k] = v` or `session[k] = v`
        if left.kind() == "subscript" {
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            let val = self.eval_expr(right, env);
            self.widen_aliased_containers(&aliased, env);
            let line = self.line_of(node);
            if let (Some(base_n), Some(sub_n)) = (
                left.child_by_field_name("value"),
                left.child_by_field_name("subscript"),
            ) {
                let base_txt = self.text(base_n);
                let key_v = self.eval_expr(sub_n, env);
                // Trust boundary violation (CWE-501): `session[k] = tainted`
                if base_txt == "session" || base_txt.ends_with(".session") {
                    let pair = [key_v.clone(), val.clone()];
                    self.record_sink_args(line, CWE_MASK_TRUST, &pair);
                    if pair.iter().any(|v| v.is_tainted_for(CWE_MASK_TRUST)) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-501",
                            rule_id: "otto.verifier.python.trust-boundary-session",
                            message: "Untrusted input is stored in the user session.",
                        });
                    }
                }
                if base_n.kind() == "identifier" {
                    let bname = base_txt.to_owned();
                    self.safe_argv_list_vars.remove(&bname);
                    if let Some(state) = env.lists.get_mut(&bname) {
                        let updated = match state {
                            ListState::Known(items) => {
                                if let Some(i) = key_v.as_const_int() {
                                    if i >= 0 && (i as usize) < items.len() {
                                        items[i as usize] = val.clone();
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    false
                                }
                            }
                            ListState::Opaque(v) => {
                                *v = v.join(&val);
                                true
                            }
                        };
                        if !updated {
                            let cur = state.summary().join(&val).join(&AbstractValue::Unknown);
                            *state = ListState::Opaque(cur);
                        }
                        return val;
                    }
                    if let Some(state) = env.maps.get_mut(&bname) {
                        let updated = match state {
                            MapState::Known(entries) => {
                                if let Some(ks) = key_v.as_const_str() {
                                    entries.insert(ks, val.clone());
                                    true
                                } else {
                                    false
                                }
                            }
                            MapState::Opaque(v) => {
                                *v = v.join(&val);
                                true
                            }
                        };
                        if !updated {
                            let cur = state.summary().join(&val).join(&AbstractValue::Unknown);
                            *state = MapState::Opaque(cur);
                        }
                        return val;
                    }
                    // Subscript store on a variable NOT in `lists`/`maps` (e.g. `Clean` list from
                    // `.split()` or `[..]+[..]`): widen it AND mark incomplete!
                    self.fixed_host_url_vars.remove(&bname);
                    widen_var(env, &bname, &val);
                    self.analysis.incomplete = true;
                    return val;
                }
                // Nested subscript/attribute store (`o["a"][0] = t`, `self.cmd[0] = t`).
                // Setting a response header (`response.headers["Location"] = ...`) does not turn
                // a JSON/safe response body into HTML XSS.
                if !base_txt.ends_with(".headers") {
                    if let Some(root) = root_identifier(base_n) {
                        let rname = self.text(root);
                        self.fixed_host_url_vars.remove(rname);
                        widen_var(env, rname, &val);
                    }
                    self.analysis.incomplete = true;
                }
            }
            return val;
        }

        // Set literal assignment: `cols = {'id'}` — track as mutable opaque container so
        // `cols.add(tainted)` widens it instead of leaving `cols` Clean.
        if left.kind() == "identifier" && right.kind() == "set" {
            let name = self.text(left).to_owned();
            let mut acc = AbstractValue::Clean;
            let mut c = right.walk();
            for ch in right.named_children(&mut c) {
                acc = acc.join(&self.eval_expr(ch, env));
            }
            env.lists
                .insert(name.clone(), ListState::Opaque(acc.clone()));
            env.vars.remove(&name);
            env.normalized_vars.remove(&name);
            return acc;
        }

        // Aliasing a tracked mutable container (`b = a` where `a` is a list/dict/set):
        // subsequent mutations through either name would desync the other, so widen both
        // and disable refutation for this function.
        if left.kind() == "identifier" && right.kind() == "identifier" {
            let lhs_name = self.text(left);
            let rhs_name = self.text(right);
            if env.lists.contains_key(rhs_name) || env.maps.contains_key(rhs_name) {
                if env.lists.contains_key(rhs_name) {
                    env.lists.insert(
                        rhs_name.to_owned(),
                        ListState::Opaque(AbstractValue::Unknown),
                    );
                    env.lists.insert(
                        lhs_name.to_owned(),
                        ListState::Opaque(AbstractValue::Unknown),
                    );
                }
                if env.maps.contains_key(rhs_name) {
                    env.maps.insert(
                        rhs_name.to_owned(),
                        MapState::Opaque(AbstractValue::Unknown),
                    );
                    env.maps.insert(
                        lhs_name.to_owned(),
                        MapState::Opaque(AbstractValue::Unknown),
                    );
                }
                env.vars.remove(lhs_name);
                env.normalized_vars.remove(lhs_name);
                self.analysis.incomplete = true;
                return AbstractValue::Unknown;
            }
        }

        let is_normalized_rhs = self.is_normalizing_call(right, 0);
        let is_fixed_host_rhs = self.branch_depth == 0
            && self.in_loop_depth == 0
            && super::frameworks::python::is_fixed_host_url_expr(self.text(right));
        let val = self.eval_expr(right, env);
        if left.kind() == "identifier" {
            let name = self.text(left).to_owned();
            if is_fixed_host_rhs {
                self.fixed_host_url_vars.insert(name.clone());
            } else {
                self.fixed_host_url_vars.remove(&name);
            }
            self.safe_argv_list_vars.remove(&name);
            self.safe_argv_tuple_vars.remove(&name);
            env.note_url_alias(&name, self.text(right));
            env.vars.insert(name.clone(), val.clone());
            if is_normalized_rhs {
                env.normalized_vars.insert(name.clone());
            } else {
                env.normalized_vars.remove(&name);
            }
            env.lists.remove(&name);
            env.maps.remove(&name);
        } else if left.kind() == "attribute" {
            // Detect Python TLS verification bypass attribute assignments:
            // `ssl._create_default_https_context = ssl._create_unverified_context`
            // `ctx.verify_mode = ssl.CERT_NONE`
            let lhs_txt = self.text(left).trim();
            let rhs_txt = self.text(right).trim();
            let is_unverified_ctx = rhs_txt.ends_with("._create_unverified_context")
                || rhs_txt == "_create_unverified_context";
            let is_cert_none = lhs_txt.ends_with(".verify_mode")
                && (rhs_txt == "CERT_NONE"
                    || rhs_txt.ends_with(".CERT_NONE")
                    || rhs_txt == "'CERT_NONE'"
                    || rhs_txt == "\"CERT_NONE\"");
            if is_unverified_ctx || is_cert_none {
                self.analysis.detected_sinks.push(SinkObservation {
                    line: self.line_of(node),
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via unverified SSL context or CERT_NONE.",
                });
            }
            // Attribute store (`self.cmd = cmd`, `obj.x = v`): widen the receiver root AND any
            // tracked/Clean container aliasing out on the RHS, and mark incomplete.
            let mut aliased = Vec::new();
            if collect_escaped_identifiers(right, self.source, env, &mut aliased) {
                self.analysis.incomplete = true;
            }
            self.widen_aliased_containers(&aliased, env);
            if let Some(root) = root_identifier(left) {
                let rname = self.text(root);
                if self.import_bindings.contains_key(rname)
                    && !env.vars.contains_key(rname)
                    && aliased.is_empty()
                {
                    // `module.setting = x` changes no local. Its functions may act differently now.
                    self.helper_steps = 0;
                    return val;
                }
                if !matches!(rname, "self" | "cls") {
                    self.fixed_host_url_vars.remove(rname);
                    widen_var(env, rname, &val);
                }
            }
            self.analysis.incomplete = true;
        } else {
            // Tuple unpacking (`a, b = ...`): havoc all target identifiers to Unknown
            // (or Tainted when RHS is tainted), and treat a locally unpacked `request`
            // from a non-tainted RHS as a local variable rather than Flask's global request.
            self.havoc_py_pattern_with_taint(left, env, val.is_any_tainted());
            self.analysis.incomplete = true;
        }
        val
    }

    fn eval_call(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let Some(func_n) = node.child_by_field_name("function") else {
            return AbstractValue::Unknown;
        };
        let func_txt = self.text(func_n);
        let line = self.line_of(node);

        // Evaluate positional & keyword arguments (also keeping raw kwarg AST text for SafeLoader,
        // PyMongo `$where`, fixed-host SSRF suppression, and escaped identifier args).
        let mut pos_args: Vec<AbstractValue> = Vec::new();
        let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
        let mut kw_raw: HashMap<String, String> = HashMap::new();
        let mut escaped_vars: Vec<String> = Vec::new();
        if let Some(arg_list) = node.child_by_field_name("arguments") {
            let mut c = arg_list.walk();
            for ch in arg_list.named_children(&mut c) {
                if ch.kind() == "keyword_argument" {
                    if let (Some(kn), Some(vn)) = (
                        ch.child_by_field_name("name"),
                        ch.child_by_field_name("value"),
                    ) {
                        let k = self.text(kn).to_owned();
                        kw_raw.insert(k.clone(), self.text(vn).to_owned());
                        if k == "url"
                            && vn.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(vn))
                        {
                            kw_raw.insert("#fixed_host_url".to_owned(), "1".to_owned());
                        }
                        if collect_escaped_identifiers(vn, self.source, env, &mut escaped_vars) {
                            self.analysis.incomplete = true;
                        }
                        let v = self.eval_expr(vn, env);
                        kw_args.insert(k, v);
                    }
                } else {
                    let pos_idx = pos_args.len();
                    if pos_idx == 0 {
                        // Expose raw positional arg 0 under reserved key `"#0"` for PyMongo
                        // `$where`/`$function` and fixed-host SSRF inspection.
                        kw_raw.insert("#0".to_owned(), self.text(ch).to_owned());
                        if ch.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(ch))
                        {
                            kw_raw.insert("#fixed_host_0".to_owned(), "1".to_owned());
                        }
                    } else if pos_idx == 1 {
                        kw_raw.insert("#1".to_owned(), self.text(ch).to_owned());
                        if ch.kind() == "identifier"
                            && self.fixed_host_url_vars.contains(self.text(ch))
                        {
                            kw_raw.insert("#fixed_host_1".to_owned(), "1".to_owned());
                        }
                    }
                    if collect_escaped_identifiers(ch, self.source, env, &mut escaped_vars) {
                        self.analysis.incomplete = true;
                    }
                    let mut value = self.eval_expr(ch, env);
                    if pos_idx == 0 && ch.kind() == "tuple" && func_txt.ends_with("make_response") {
                        value = self.response_body(ch, value, env);
                    }
                    pos_args.push(value);
                }
            }
        }

        let (obj_opt, mname) = if func_n.kind() == "attribute" {
            (
                func_n.child_by_field_name("object"),
                func_n
                    .child_by_field_name("attribute")
                    .map(|n| self.text(n))
                    .unwrap_or(""),
            )
        } else {
            (None, func_txt)
        };
        let obj_txt = obj_opt.map(|o| self.text(o)).unwrap_or("");
        super::url_safety::whole_folder_args(mname, &mut pos_args);
        self.note_plain_response(node, mname, &mut pos_args, &mut kw_args);

        // Read before the call can change the object it starts from.
        let before = obj_opt
            .filter(|o| o.kind() != "identifier")
            .map(|o| self.eval_expr(o, env));

        // 1. Bounded list/dict mutations & lookups on identifier receivers. Any unmodeled method
        //    on a tracked list/dict (e.g. `update`, `extend`, `insert`, `setdefault`) widens it
        //    to Opaque(existing ⊔ args ⊔ Unknown) so stale Known state never survives.
        if let Some(obj) = obj_opt {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.lists.contains_key(var) {
                    if !matches!(mname, "append" | "extend") {
                        self.safe_argv_list_vars.remove(var);
                    }
                    if let Some(res) = self.handle_py_list_call(var, mname, &pos_args, env) {
                        if mname == "append" && !escaped_vars.is_empty() {
                            self.widen_aliased_containers(&escaped_vars, env);
                        }
                        return res;
                    }
                    let widened = pos_args
                        .iter()
                        .chain(kw_args.values())
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.lists.insert(var.to_owned(), ListState::Opaque(widened));
                }
                if env.maps.contains_key(var) {
                    if let Some(res) = handle_config_call(var, mname, &pos_args, env)
                        .or_else(|| self.handle_py_dict_call(var, mname, &pos_args, env))
                    {
                        return res;
                    }
                    let widened = pos_args
                        .iter()
                        .chain(kw_args.values())
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.maps.insert(var.to_owned(), MapState::Opaque(widened));
                }
            } else if !matches!(
                mname,
                "strip"
                    | "lstrip"
                    | "rstrip"
                    | "lower"
                    | "upper"
                    | "title"
                    | "encode"
                    | "decode"
                    | "replace"
                    | "split"
                    | "join"
                    | "format"
                    | "startswith"
                    | "isprintable"
                    | "endswith"
                    | "get"
                    | "getlist"
                    | "get_json"
                    | "get_data"
            ) {
                // Non-identifier receiver mutation (`o["a"].append(t)`, `self.items.append(t)`):
                // widen the root container/variable and disable refutation — but never treat
                // module-qualified calls (`os.path.realpath`, `urllib.parse.quote`) as mutations!
                if let Some(root) = root_identifier(obj) {
                    let rname = self.text(root);
                    if !matches!(rname, "self" | "cls" | "request" | "req")
                        && !self.import_bindings.contains_key(rname)
                        && (env.vars.contains_key(rname)
                            || env.lists.contains_key(rname)
                            || env.maps.contains_key(rname))
                    {
                        let arg_join = if responses::only_asks(mname) {
                            AbstractValue::Unknown
                        } else {
                            self.handed_on(node, &pos_args, &kw_args, &kw_raw)
                        };
                        self.fixed_host_url_vars.remove(rname);
                        widen_var(env, rname, &arg_join);
                        self.analysis.incomplete = true;
                    }
                }
            }
        }

        let recv_val = before
            .or_else(|| obj_opt.map(|o| self.eval_expr(o, env)))
            .unwrap_or(AbstractValue::Unknown);

        // 2. Check standard & framework Python sinks (using pre-escape argument values so
        //    e.g. `subprocess.run(cmd)` sees `cmd`'s evaluated elements before widening).
        let matched_xss_sink = !self.is_read_as_text(node, mname)
            && self.check_py_sink(
                line, func_txt, obj_txt, mname, &recv_val, &pos_args, &kw_args, &kw_raw,
            );

        self.check_more_calls(
            node, line, func_txt, obj_txt, mname, &recv_val, &pos_args, &kw_args, env,
        );

        self.check_mongo_filter(node, line, obj_txt, mname, env);

        // 2b. Container / Clean-var escape: any tracked list/dict/set or `Clean` identifier
        //     (e.g. from `.split()` or `[..]+[..]`) passed as an argument to a non-read-only call
        //     (e.g. `add_args(cmd, request)`) could be mutated in place, so widen it now.
        if !matches!(
            mname,
            "len"
                | "str"
                | "int"
                | "float"
                | "bool"
                | "join"
                | "format"
                | "print"
                | "repr"
                | "type"
                | "isinstance"
        ) {
            for cname in escaped_vars {
                self.fixed_host_url_vars.remove(&cname);
                widen_var(env, &cname, &AbstractValue::Unknown);
            }
        }

        if let Some(value) =
            self.follow_call(func_txt, obj_txt, mname, &pos_args, &kw_args, env, line)
        {
            return responses::mark_record(mname, value);
        }

        let names = (func_txt, obj_txt, mname);
        if let Some(value) = self.address_call(names, &pos_args, &kw_args, &recv_val) {
            return value;
        }

        // 3. CWE-typed verified sanitizers (rejects same-file-defined functions and bare
        //    unimported names like `from re import escape`).
        if let Some(mask) = self.resolve_py_sanitizer_mask(func_txt, obj_txt, mname) {
            let input = pos_args.first().unwrap_or(&recv_val);
            // Without `<` the text can't declare an XML entity either.
            let xml = if mask == CWE_MASK_XSS && mname == "escape" {
                CWE_MASK_XXE
            } else {
                0
            };
            return input.with_sanitized(mask | xml);
        }

        // Escapers that are only enough in one position keep the value tainted.
        if !self.file_defined_fns.contains(mname) {
            let full = self
                .import_bindings
                .get(func_txt)
                .cloned()
                .unwrap_or_else(|| func_txt.to_owned());
            // Drops every key that starts with `$`.
            if full == "mongosanitizer.sanitizer.sanitize" {
                return AbstractValue::Unknown;
            }
            let marker = match full.as_str() {
                "re.escape" | "regex.escape" => Some(super::eval::CWE_MASK_REGEX),
                "os.path.basename" | "posixpath.basename" | "ntpath.basename" => {
                    Some(super::url_safety::ONE_SEGMENT)
                }
                "ldap.dn.escape_dn_chars" | "ldap3.utils.dn.escape_rdn" => {
                    Some(super::url_safety::LDAP_NAME)
                }
                _ => None,
            };
            if let (Some(marker), Some(input)) = (marker, pos_args.first()) {
                return input.with_sanitized(marker);
            }
        }

        if let Some(value) = self.eval_response_call(
            func_txt,
            obj_txt,
            mname,
            obj_opt.is_none(),
            matched_xss_sink,
            (&pos_args, &kw_args, &kw_raw),
            env,
        ) {
            return value;
        }

        // 4. External input sources (built-in + 26-framework catalog).
        if self.http_handler {
            if obj_txt == "self.headers" {
                return AbstractValue::Tainted.with_sanitized(super::eval::RAW_HEADER);
            }
            // The standard one drops every `..`.
            if func_txt == "self.translate_path"
                && !self.module.defined_fns.contains("translate_path")
            {
                if let Some(path) = pos_args.first() {
                    return path.with_sanitized(CWE_MASK_PATH);
                }
            }
            if obj_txt == "self.rfile" {
                return AbstractValue::Tainted;
            }
        }
        if self.request_alias(obj_txt).is_some_and(|obj| {
            let func = format!("{obj}.{mname}");
            is_py_source_call(&func, &obj, mname)
                || super::frameworks::python::is_py_framework_source_call(&func, &obj, mname)
        }) {
            return AbstractValue::Tainted;
        }
        if self.own_request(obj_txt, env) {
            // Built by this code: only what was put into it counts.
        } else if is_py_source_call(func_txt, obj_txt, mname)
            || super::frameworks::python::is_py_framework_source_call(func_txt, obj_txt, mname)
        {
            return AbstractValue::Tainted;
        }

        // 5. Pure Python string/encoding/numeric conversions (including kwargs!), never shadowed
        //    by a same-file local definition.
        if obj_opt.is_some() || !self.file_defined_fns.contains(mname) {
            if let Some(res) = eval_py_pure_call(
                func_txt,
                obj_opt.is_some(),
                mname,
                &recv_val,
                &pos_args,
                &kw_args,
            ) {
                return res;
            }
        }

        // 6. Unmodeled calls can change the object they start from.
        if let Some(obj) = obj_opt {
            self.widen_receiver(node, obj, mname, (&pos_args, &kw_args, &kw_raw), env);
        }
        // Known to hand on the text inside.
        let full = self.resolve_imported_prefix(func_txt);
        // Only the folder, the first part, can lead somewhere else.
        let joins = ["werkzeug.", "flask."].iter().any(|m| full.starts_with(m));
        if joins && full.ends_with(".safe_join") {
            let folder = pos_args.first().is_some_and(carries_input);
            let given = pos_args.iter().any(carries_input);
            return match (folder, given) {
                (true, _) => AbstractValue::Tainted,
                (false, true) => AbstractValue::Sanitized(CWE_MASK_PATH),
                (false, false) => AbstractValue::Unknown,
            };
        }
        let json = matches!(full.as_str(), "json.loads" | "json.dumps");
        if recv_val.is_unprotected()
            || (json && pos_args.first().is_some_and(AbstractValue::is_unprotected))
        {
            return AbstractValue::Tainted;
        }
        let given = pos_args.iter().chain(kw_args.values());
        responses::mark_record(mname, self.guess_result(given.chain([&recv_val])))
    }

    /// Conservative taint propagation for unmodeled calls: never preserve `Sanitized` masks
    /// through unknown calls, and widen an untracked mutable identifier receiver (e.g. a
    /// user object or set mutated via `obj.add(tainted)`). Never widen immutable `str`
    /// read-only predicates/transforms (e.g. `resolved.startswith("/srv/")` MUST NOT wipe
    /// `normalized_vars` during `if` condition evaluation!).
    fn widen_receiver(
        &mut self,
        node: Node<'a>,
        obj: Node<'a>,
        mname: &str,
        (pos_args, kw_args, kw_raw): (
            &[AbstractValue],
            &HashMap<String, AbstractValue>,
            &HashMap<String, String>,
        ),
        env: &mut Env,
    ) {
        if obj.kind() == "identifier"
            && !matches!(
                mname,
                "startswith"
                    // A cookie is a header, not part of the response body.
                    | "set_cookie"
                    | "set_signed_cookie"
                    | "delete_cookie"
                    | "isprintable"
                    | "is_relative_to"
                    | "exists"
                    | "is_file"
                    | "is_dir"
                    | "endswith"
                    | "find"
                    | "rfind"
                    | "index"
                    | "rindex"
                    | "count"
                    | "isdigit"
                    | "isalnum"
                    | "isalpha"
                    | "isascii"
                    | "isdecimal"
                    | "isnumeric"
                    | "islower"
                    | "isupper"
                    | "isspace"
                    | "strip"
                    | "lstrip"
                    | "rstrip"
                    | "lower"
                    | "upper"
                    | "title"
                    | "casefold"
                    | "split"
                    | "rsplit"
                    | "splitlines"
                    | "partition"
                    | "rpartition"
                    | "replace"
                    | "encode"
                    | "decode"
                    | "format"
                    | "removeprefix"
                    | "removesuffix"
            )
        {
            let var = self.text(obj);
            let asks = responses::only_asks(mname);
            let skip = asks && responses::is_record(&env.get_var(var));
            if env.vars.contains_key(var) && !skip {
                let arg_join = if asks {
                    AbstractValue::Unknown
                } else {
                    self.handed_on(node, pos_args, kw_args, kw_raw)
                };
                self.fixed_host_url_vars.remove(var);
                // Calling a method doesn't change what kind of object it is.
                let kind = env.obj_concrete.get(var).cloned();
                widen_var(env, var, &arg_join);
                if let Some(kind) = kind {
                    env.obj_concrete.insert(var.to_owned(), kind);
                }
            }
        }
    }

    /// What a function nobody read returns for these inputs. It may well hand them on, but whether
    /// the text would still be markup, or the client's to choose, is not known.
    fn guess_result<'v>(
        &self,
        mut inputs: impl Iterator<Item = &'v AbstractValue>,
    ) -> AbstractValue {
        if !inputs.any(carries_input) {
            return AbstractValue::Unknown;
        }
        AbstractValue::Sanitized(GUESSED)
    }

    /// Calls that build a response or a page: what their result is safe for.
    #[allow(clippy::too_many_arguments)]
    fn eval_response_call(
        &self,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        is_bare: bool,
        matched_xss_sink: bool,
        (pos_args, kw_args, kw_raw): (
            &[AbstractValue],
            &HashMap<String, AbstractValue>,
            &HashMap<String, String>,
        ),
        env: &Env,
    ) -> Option<AbstractValue> {
        // 3a. Django `format_html(fmt, *args)` / `format_html_join(sep, fmt, args)`:
        //     require verified Django module/import qualifier (never a same-file shadow or arbitrary
        //     receiver) and a provably safe format-string template.
        let is_django_format_html = !self.file_defined_fns.contains(mname)
            && (obj_txt == "html"
                || obj_txt.ends_with("django.utils.html")
                || (obj_txt.is_empty() && self.imports.iter().any(|i| i.contains("django"))));
        if is_django_format_html
            && mname == "format_html"
            && pos_args.first().is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(1)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return Some(folded.with_sanitized(CWE_MASK_XSS));
        }
        if is_django_format_html
            && mname == "format_html_join"
            && pos_args.get(1).is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(2)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return Some(folded.with_sanitized(CWE_MASK_XSS));
        }
        // Flask `render_template_string("static {{ x }}", x=tainted)`: Flask auto-escapes
        // template context variables when the template source (arg 0) is a constant literal.
        if !self.file_defined_fns.contains(mname)
            && (func_txt == "render_template_string"
                || func_txt.ends_with(".render_template_string"))
            && pos_args.first().is_some_and(AbstractValue::is_always_safe)
        {
            let folded = pos_args
                .iter()
                .skip(1)
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return Some(folded.with_sanitized(CWE_MASK_XSS));
        }

        // 3b. Auto-escaping template & JSON/redirect response builders:
        //     - Never apply when `check_py_sink` matched an XSS sink on this call, or when a
        //       bare call is shadowed by a same-file function definition.
        //     - Bare `Response(...)` is treated as safe ONLY when Django REST Framework is
        //       imported OR an explicit non-HTML content_type/mimetype/media_type is passed
        //       (preventing Flask/Starlette `Response(response=unknown)` from falsely refuting XSS!).
        let is_bare_local_fn = is_bare && self.file_defined_fns.contains(mname);
        let is_bare_response = func_txt == "Response";
        let bare_response_is_safe = !is_bare_response
            || self.imports.iter().any(|i| i.contains("rest_framework"))
            || ["content_type", "mimetype", "media_type"].iter().any(|k| {
                kw_raw.get(*k).is_some_and(|v| {
                    let lv = v.to_ascii_lowercase();
                    !lv.contains("html") && !lv.contains("xml") && !lv.contains("svg")
                })
            });
        if !matched_xss_sink
            && !is_bare_local_fn
            && bare_response_is_safe
            && super::frameworks::python::is_py_safe_response_call(func_txt)
        {
            let folded = pos_args
                .iter()
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            return Some(folded.with_sanitized(CWE_MASK_XSS));
        }

        // `make_response(body)` holds the body; it is no plain text to compare with.
        if !is_bare_local_fn && self.resolve_imported_prefix(func_txt) == "flask.make_response" {
            return Some(match pos_args.first() {
                Some(AbstractValue::ConstStr(_)) | None => AbstractValue::Clean,
                Some(body) => body.clone(),
            });
        }
        // A template file escapes or not; its text and settings aren't known here.
        if mname == "render"
            && (obj_txt.contains(".get_template(")
                || env
                    .obj_concrete
                    .get(obj_txt)
                    .is_some_and(|k| k == KIND_TEMPLATE))
        {
            return Some(AbstractValue::Unknown);
        }
        None
    }

    /// Client JSON used as a MongoDB filter can add query operators.
    fn check_mongo_filter(
        &mut self,
        node: Node<'a>,
        line: u64,
        obj_txt: &str,
        mname: &str,
        env: &mut Env,
    ) {
        if matches!(
            mname,
            "find"
                | "find_one"
                | "find_one_and_update"
                | "find_one_and_delete"
                | "find_one_and_replace"
                | "count_documents"
                | "delete_one"
                | "delete_many"
                | "update_one"
                | "update_many"
        ) && !obj_txt.is_empty()
            && ["pymongo", "motor", "mongoengine", "bson"]
                .iter()
                .any(|lib| self.imports.iter().any(|i| i.contains(lib)))
        {
            let filter = node.child_by_field_name("arguments").and_then(|list| {
                let mut c = list.walk();
                let args: Vec<Node<'a>> = list.named_children(&mut c).collect();
                args.iter()
                    .find(|a| {
                        a.child_by_field_name("name")
                            .is_some_and(|n| self.text(n) == "filter")
                    })
                    .and_then(|a| a.child_by_field_name("value"))
                    .or_else(|| {
                        args.first()
                            .copied()
                            .filter(|a| a.kind() != "keyword_argument")
                    })
            });
            if filter.is_some_and(|f| self.filter_takes_client_json(f, env, 0)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-943",
                    rule_id: "otto.verifier.python.nosql-injection",
                    message: "JSON from the client is used in a MongoDB filter, where it can add query operators.",
                });
            }
        }
    }

    fn handle_py_list_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "append" => {
                let v = args.first().cloned().unwrap_or(AbstractValue::Unknown);
                if let Some(ListState::Known(items)) = env.lists.get_mut(var) {
                    if items.len() < MAX_LIST_SLOTS {
                        items.push(v);
                        return Some(AbstractValue::Clean);
                    }
                }
                let s = env
                    .lists
                    .get(var)
                    .map(ListState::summary)
                    .unwrap_or(AbstractValue::Unknown);
                env.lists
                    .insert(var.to_owned(), ListState::Opaque(s.join(&v)));
                Some(AbstractValue::Clean)
            }
            "pop" => {
                if let Some(ListState::Known(items)) = env.lists.get_mut(var) {
                    if items.is_empty() {
                        return Some(AbstractValue::Clean);
                    }
                    let idx = args
                        .first()
                        .and_then(AbstractValue::as_const_int)
                        .unwrap_or(items.len() as i64 - 1);
                    let pos = if idx < 0 {
                        items.len() as i64 + idx
                    } else {
                        idx
                    };
                    if pos >= 0 && (pos as usize) < items.len() {
                        return Some(items.remove(pos as usize));
                    }
                }
                env.lists.get(var).map(ListState::summary)
            }
            "clear" => {
                env.lists
                    .insert(var.to_owned(), ListState::Known(Vec::new()));
                Some(AbstractValue::Clean)
            }
            _ => None,
        }
    }

    fn handle_py_dict_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "get" => {
                let default_v = args.get(1).cloned().unwrap_or(AbstractValue::Clean);
                match env.maps.get(var) {
                    Some(MapState::Known(entries)) => {
                        if let Some(k) = args.first().and_then(AbstractValue::as_const_str) {
                            return Some(entries.get(&k).cloned().unwrap_or(default_v));
                        }
                        Some(MapState::Known(entries.clone()).summary().join(&default_v))
                    }
                    Some(MapState::Opaque(v)) => Some(v.join(&default_v)),
                    None => None,
                }
            }
            "pop" => {
                let default_v = args.get(1).cloned().unwrap_or(AbstractValue::Clean);
                if let Some(MapState::Known(entries)) = env.maps.get_mut(var) {
                    if let Some(k) = args.first().and_then(AbstractValue::as_const_str) {
                        return Some(entries.remove(&k).unwrap_or(default_v));
                    }
                }
                env.maps.get(var).map(|m| m.summary().join(&default_v))
            }
            "clear" => {
                env.maps
                    .insert(var.to_owned(), MapState::Known(HashMap::new()));
                Some(AbstractValue::Clean)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_py_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        recv_val: &AbstractValue,
        pos_args: &[AbstractValue],
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) -> bool {
        // 0. TLS verification bypass (CWE-295): checked independently so a call like
        //    `requests.get(tainted_url, verify=False)` can report both SSRF and TLS bypass,
        //    and `requests.get("https://api.example.com", verify=False)` still reports CWE-295.
        self.check_py_tls_bypass(line, func_txt, obj_txt, mname, kw_args, kw_raw);

        if self.check_py_builtin_sink(
            line, func_txt, obj_txt, mname, recv_val, pos_args, kw_args, kw_raw,
        ) {
            return false;
        }
        if let Some(hit) = super::frameworks::python::match_py_framework_sink(
            func_txt,
            obj_txt,
            mname,
            pos_args,
            kw_args,
            kw_raw,
            &self.imports,
        ) {
            if let Some(file) = responses::unread_file(mname, pos_args, kw_args) {
                self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(file));
                return false;
            }
            self.record_py_framework_hit(line, hit, Some(recv_val), pos_args);
            return hit.cwe == "CWE-79";
        }
        false
    }

    fn record_py_framework_hit(
        &mut self,
        line: u64,
        hit: super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        pos_args: &[AbstractValue],
    ) {
        if hit.scope == super::frameworks::SinkArgScope::Unconditional {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
            return;
        }
        let relevant = hit.relevant_args(recv, pos_args);
        if relevant.is_empty() {
            return;
        }
        if hit.mask != 0 {
            self.record_sink_args(line, hit.mask, &relevant);
        }
        if hit.is_tainted(&relevant) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
        }
    }
}

#[cfg(test)]
mod tests;
