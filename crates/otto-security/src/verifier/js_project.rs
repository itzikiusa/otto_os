//! Fast, deterministic cross-file inter-procedural taint analysis for JS, TS, TSX, React,
//! Angular, and Svelte/SvelteKit projects.
//!
//! Follows untrusted HTTP/request input across ESM imports, CommonJS `require`, barrel
//! re-exports, SvelteKit `$lib` / `@/` / `~/` aliases, NestJS/Angular constructor DI, and
//! class/object method calls up to 6 hops (e.g. `routes/user.ts -> services/userService.ts ->
//! db/userDao.ts`).
//!
//! Soundness & precision invariants:
//! - Parameter taint is seeded ONLY from proven external request sources in callers (never from
//!   constants, scalar coercions like `parseInt`/`Number`, or CWE-sanitized values).
//! - Parameterized SQL (constant SQL template with bound parameters), fixed-host URLs,
//!   path-canonicalization + `startsWith` containment checks, allowlist checks, and CWE-typed
//!   sanitizers (`DOMPurify.sanitize`, `escapeHtml`, `shell-quote`, etc.) are respected so safe
//!   cross-file flows produce zero false positives.
//! - Each project file is parsed at most once with tree-sitter; bounded by file, hop, and
//!   worklist limits so analysis finishes in a few milliseconds.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use globset::GlobSet;
use tree_sitter::Node;

use super::eval::{
    AbstractValue, SinkObservation, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_PATH,
    CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_SSRF, CWE_MASK_XSS,
};
use super::frameworks::{js_ts, svelte, SinkArgScope};
use super::polyglot::{is_function_node, parse_poly, PolyLang};
use super::polyglot_detectors::is_plain_ident;
use super::VerifyOptions;

const MAX_PROJECT_FILES: usize = 1_500;
const MAX_HOPS: u8 = 6;
const MAX_WORKLIST: usize = 4_096;
const MAX_PARAM_INDEX: usize = 15;
const SRC_BIT: u32 = 1 << 31;
const ALL_PARAM_BITS: u32 = (1 << 16) - 1;

const TEST_DIRS: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "__mocks__",
    "spec",
    "specs",
    "e2e",
    "fixtures",
    "testdata",
    "mocks",
];

/// A sink reached via proven cross-file taint, along with the entry-point file and line.
pub(crate) type CrossFileHit = (SinkObservation, Option<String>, Option<u64>);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct FlowVal {
    /// Bit `0..=15`: flows from parameter `i`; bit `31` (`SRC_BIT`): flows from an untrusted source.
    bits: u32,
    /// CWE bitmask for which this value has been sanitized/guarded.
    sanitized: u32,
    /// Set when the expression is a compile-time constant string literal (for sink checks like
    /// parameterized SQL or fixed-program spawn).
    is_const_str: bool,
}

impl FlowVal {
    const CLEAN: Self = Self {
        bits: 0,
        sanitized: 0,
        is_const_str: false,
    };

    const CONST_STR: Self = Self {
        bits: 0,
        sanitized: 0,
        is_const_str: true,
    };

    const SOURCE: Self = Self {
        bits: SRC_BIT,
        sanitized: 0,
        is_const_str: false,
    };

    fn param(idx: usize) -> Self {
        Self {
            bits: 1u32 << idx.min(MAX_PARAM_INDEX),
            sanitized: 0,
            is_const_str: false,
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
        Self {
            bits,
            sanitized,
            is_const_str: self.is_const_str && other.is_const_str,
        }
    }

    fn with_sanitized(self, mask: u32) -> Self {
        if self.bits == 0 {
            return self;
        }
        Self {
            bits: self.bits,
            sanitized: self.sanitized | mask,
            is_const_str: false,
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

    fn to_abstract(self, raw: &str) -> AbstractValue {
        if self.bits != 0 {
            if self.sanitized != 0 {
                AbstractValue::Sanitized(self.sanitized)
            } else {
                AbstractValue::Tainted
            }
        } else if self.is_const_str {
            let trimmed = raw.trim();
            if let Some(s) = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    trimmed
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                })
                .or_else(|| trimmed.strip_prefix('`').and_then(|s| s.strip_suffix('`')))
            {
                AbstractValue::ConstStr(s.to_owned())
            } else {
                AbstractValue::Clean
            }
        } else {
            AbstractValue::Unknown
        }
    }
}

#[derive(Clone)]
struct ParamSink {
    param_bits: u32,
    sanitized_mask: u32,
    sink_mask: u32,
    sink: SinkObservation,
}

#[derive(Clone)]
struct CallEdge {
    target_file: String,
    target_fn: String,
    arg_index: usize,
    from_bits: u32,
    sanitized_mask: u32,
    call_line: u64,
}

#[derive(Default)]
struct FnSummary {
    /// Sinks reached when one or more parameters (`0..=15`) are tainted.
    param_sinks: Vec<ParamSink>,
    /// Outgoing cross-file (or multi-hop) call edges carrying either `SRC_BIT` or param bits.
    edges: Vec<CallEdge>,
    /// Return value bitmask (params or `SRC_BIT` returned by this function).
    return_bits: u32,
}

#[derive(Default)]
struct FileSummary {
    /// Local symbol -> `(target_rel_path, exported_symbol_name)`.
    named_imports: HashMap<String, (String, String)>,
    /// Namespace / CommonJS default object import (`import * as dao from './dao'`).
    ns_imports: HashMap<String, String>,
    /// Barrel re-exports: exported symbol -> `(target_rel_path, exported_symbol_name)`.
    reexports: HashMap<String, (String, String)>,
    /// Wildcard re-export targets (`export * from './x'`).
    star_reexports: Vec<String>,
    /// Module-level variable -> class/object name (`const svc = new UserService()`).
    module_instances: HashMap<String, String>,
    /// Class name -> field name -> injected/assigned class name (`this.repo` -> `UserRepo`).
    class_fields: HashMap<String, HashMap<String, String>>,
    /// Raw import module strings (for library sanitizer verification).
    raw_imports: HashSet<String>,
    /// Function summaries keyed by exported name (`"foo"`, `"default"`, `"ClassName.method"`).
    functions: HashMap<String, FnSummary>,
    /// Entry-point outgoing edges from anonymous route handlers / top-level code.
    entry_edges: Vec<CallEdge>,
}

/// Discovers cross-file JS/TS/TSX/Angular/Svelte vulnerabilities across the project.
pub(super) fn cross_file_sinks(
    root: &Path,
    files: &[(String, PathBuf)],
    opts: &VerifyOptions<'_>,
    excludes: Option<&GlobSet>,
) -> HashMap<String, Vec<CrossFileHit>> {
    let mut result: HashMap<String, Vec<CrossFileHit>> = HashMap::new();
    let has_js = files.iter().any(|(rel, _)| is_js_ts_svelte(rel));
    if !has_js {
        return result;
    }
    let everything = opts
        .selected_files
        .map(|_| super::collect_target_files(root, None, None, excludes, opts.cancel));
    let scope = everything.as_deref().unwrap_or(files);

    let js_files: Vec<(String, PathBuf)> = scope
        .iter()
        .filter(|(rel, _)| is_js_ts_svelte(rel) && !is_test_path(rel))
        .take(MAX_PROJECT_FILES)
        .cloned()
        .collect();
    if js_files.len() < 2 {
        return result;
    }

    let known_files: HashSet<String> = js_files.iter().map(|(rel, _)| rel.clone()).collect();
    let selected_set: Option<HashSet<&str>> = opts
        .selected_files
        .map(|_| files.iter().map(|(rel, _)| rel.as_str()).collect());

    // Pass 1: Read & parse each JS/TS/Svelte file ONCE, extracting imports, DI bindings, and summaries.
    let mut raw_sources: Vec<(String, String)> = Vec::with_capacity(js_files.len());
    let mut summaries: HashMap<String, FileSummary> = HashMap::with_capacity(js_files.len());
    for (rel, abs) in &js_files {
        if super::is_cancelled(opts.cancel) {
            return result;
        }
        let Ok(meta) = std::fs::symlink_metadata(abs) else {
            continue;
        };
        if !meta.is_file() || meta.len() > super::MAX_SOURCE_BYTES {
            continue;
        }
        let Ok(raw_src) = std::fs::read_to_string(abs) else {
            continue;
        };
        if is_minified_line(&raw_src) {
            continue;
        }
        let summary = analyze_file(rel, &raw_src, &known_files, None);
        raw_sources.push((rel.clone(), raw_src));
        summaries.insert(rel.clone(), summary);
    }

    // Pass 2: If any exported helpers directly return request sources (e.g. `getUserId(req)`),
    // re-analyze ONLY the files that import them so callers receive `SRC_BIT` on those calls!
    let source_returners = compute_source_returners(&summaries);
    if !source_returners.is_empty() {
        let affected_files: HashSet<String> =
            source_returners.iter().map(|(f, _)| f.clone()).collect();
        for (rel, raw_src) in &raw_sources {
            let imports_helper = summaries.get(rel).is_some_and(|s| {
                s.named_imports
                    .values()
                    .any(|(f, _)| affected_files.contains(f))
                    || s.ns_imports.values().any(|f| affected_files.contains(f))
            });
            if imports_helper {
                let updated = analyze_file(rel, raw_src, &known_files, Some(&source_returners));
                summaries.insert(rel.clone(), updated);
            }
        }
    }

    // Pass 3: Bounded BFS worklist propagation from all entry-point `SRC_BIT` cross-file edges.
    // Item: (target_file, target_fn, param_idx, sanitized_mask, origin_file, origin_line, hops)
    let mut queue: VecDeque<(String, String, usize, u32, String, u64, u8)> = VecDeque::new();
    let mut visited: HashSet<(String, String, usize, u32)> = HashSet::new();

    for (caller_file, file_sum) in &summaries {
        let all_edges = file_sum
            .entry_edges
            .iter()
            .chain(file_sum.functions.values().flat_map(|f| f.edges.iter()));
        for edge in all_edges {
            if (edge.from_bits & SRC_BIT) == 0 {
                continue;
            }
            if edge.arg_index > MAX_PARAM_INDEX {
                continue;
            }
            if let Some((res_file, res_fn)) =
                resolve_fn_target(&summaries, &edge.target_file, &edge.target_fn)
            {
                let key = (
                    res_file.clone(),
                    res_fn.clone(),
                    edge.arg_index,
                    edge.sanitized_mask,
                );
                if visited.insert(key) {
                    queue.push_back((
                        res_file,
                        res_fn,
                        edge.arg_index,
                        edge.sanitized_mask,
                        caller_file.clone(),
                        edge.call_line,
                        1,
                    ));
                }
            }
        }
    }

    let mut emitted: HashSet<(String, u64, &'static str)> = HashSet::new();
    let mut steps = 0usize;
    while let Some((file, fn_key, param_idx, san_mask, orig_file, orig_line, hops)) =
        queue.pop_front()
    {
        steps += 1;
        if steps > MAX_WORKLIST {
            break;
        }
        let Some(file_sum) = summaries.get(&file) else {
            continue;
        };
        let Some(fn_sum) = file_sum.functions.get(&fn_key) else {
            continue;
        };
        let bit = 1u32 << param_idx;

        // Emit any sink in this callee that depends on `param_idx` and is not sanitized.
        for ps in &fn_sum.param_sinks {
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
                if !sel.contains(file.as_str()) {
                    continue;
                }
            }
            if emitted.insert((file.clone(), ps.sink.line, ps.sink.cwe)) {
                result.entry(file.clone()).or_default().push((
                    ps.sink.clone(),
                    Some(orig_file.clone()),
                    Some(orig_line),
                ));
            }
        }

        // Propagate through outgoing edges of this callee.
        if hops >= MAX_HOPS {
            continue;
        }
        for edge in &fn_sum.edges {
            if (edge.from_bits & bit) == 0 || edge.arg_index > MAX_PARAM_INDEX {
                continue;
            }
            let combined_san = san_mask | edge.sanitized_mask;
            if let Some((res_file, res_fn)) =
                resolve_fn_target(&summaries, &edge.target_file, &edge.target_fn)
            {
                let key = (
                    res_file.clone(),
                    res_fn.clone(),
                    edge.arg_index,
                    combined_san,
                );
                if visited.insert(key) {
                    queue.push_back((
                        res_file,
                        res_fn,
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

    // Pass 4: SvelteKit route pair cross-file XSS (`+page.server.ts` load/actions returning
    // untrusted request data -> sibling `+page.svelte` rendering `{@html data.*}`/`{@html form.*}`).
    check_sveltekit_page_pairs(
        &raw_sources,
        &summaries,
        selected_set.as_ref(),
        &mut emitted,
        &mut result,
    );

    result
}

fn check_sveltekit_page_pairs(
    raw_sources: &[(String, String)],
    summaries: &HashMap<String, FileSummary>,
    selected_set: Option<&HashSet<&str>>,
    emitted: &mut HashSet<(String, u64, &'static str)>,
    result: &mut HashMap<String, Vec<CrossFileHit>>,
) {
    let mut tainted_load_dirs: HashMap<String, String> = HashMap::new();
    let mut tainted_action_dirs: HashMap<String, String> = HashMap::new();
    for (rel, sum) in summaries {
        let fname = rel.rsplit('/').next().unwrap_or(rel);
        let dir = rel
            .rsplit_once('/')
            .map_or_else(String::new, |(d, _)| d.to_owned());
        if matches!(
            fname,
            "+page.server.ts"
                | "+page.server.js"
                | "+page.ts"
                | "+page.js"
                | "+layout.server.ts"
                | "+layout.server.js"
        ) {
            if sum
                .functions
                .get("load")
                .is_some_and(|f| (f.return_bits & SRC_BIT) != 0)
            {
                tainted_load_dirs.insert(dir.clone(), rel.clone());
            }
            if sum
                .functions
                .iter()
                .any(|(k, f)| k.starts_with("actions.") && (f.return_bits & SRC_BIT) != 0)
            {
                tainted_action_dirs.insert(dir, rel.clone());
            }
        }
    }
    if tainted_load_dirs.is_empty() && tainted_action_dirs.is_empty() {
        return;
    }
    for (rel, raw_src) in raw_sources {
        let fname = rel.rsplit('/').next().unwrap_or(rel);
        if !matches!(fname, "+page.svelte" | "+layout.svelte") {
            continue;
        }
        if let Some(sel) = selected_set {
            if !sel.contains(rel.as_str()) {
                continue;
            }
        }
        let dir = rel
            .rsplit_once('/')
            .map_or_else(String::new, |(d, _)| d.to_owned());
        let load_src = tainted_load_dirs.get(&dir);
        let action_src = tainted_action_dirs.get(&dir);
        if load_src.is_none() && action_src.is_none() {
            continue;
        }
        for (idx, line) in raw_src.lines().enumerate() {
            let Some((_, after)) = line.split_once("{@html") else {
                continue;
            };
            let expr = after.split('}').next().unwrap_or(after).trim();
            let lower = expr.to_ascii_lowercase();
            if ["sanitize", "purify", "escape", "xss("]
                .iter()
                .any(|s| lower.contains(s))
            {
                continue;
            }
            let origin = if (expr.contains("data.") || expr == "data") && load_src.is_some() {
                load_src.cloned()
            } else if (expr.contains("form.") || expr == "form") && action_src.is_some() {
                action_src.cloned()
            } else {
                None
            };
            if let Some(orig_file) = origin {
                let line_no = idx as u64 + 1;
                if emitted.insert((rel.clone(), line_no, "CWE-79")) {
                    result.entry(rel.clone()).or_default().push((
                        SinkObservation {
                            line: line_no,
                            cwe: "CWE-79",
                            rule_id: "otto.verifier.svelte.html-directive-xss",
                            message: "Untrusted data returned by SvelteKit load/action is rendered unescaped via {@html}.",
                        },
                        Some(orig_file),
                        Some(1),
                    ));
                }
            }
        }
    }
}

fn is_js_ts_svelte(rel: &str) -> bool {
    matches!(
        Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "svelte")
    )
}

fn is_test_path(rel: &str) -> bool {
    let fname = rel.rsplit('/').next().unwrap_or(rel);
    if [".test.", ".spec.", "-spec.", ".e2e."]
        .iter()
        .any(|m| fname.contains(m))
    {
        return true;
    }
    rel.rsplit('/').skip(1).any(|dir| TEST_DIRS.contains(&dir))
}

fn is_minified_line(src: &str) -> bool {
    src.lines().take(5).any(|l| l.len() > 4_000)
}

fn poly_lang_for(rel: &str) -> Option<PolyLang> {
    match Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()?
    {
        "js" | "jsx" | "mjs" | "cjs" => Some(PolyLang::JavaScript),
        "ts" | "mts" | "cts" | "svelte" => Some(PolyLang::TypeScript),
        "tsx" => Some(PolyLang::Tsx),
        _ => None,
    }
}

/// For `.svelte` files, keeps only `<script>...</script>` content while preserving 1-based lines.
fn extract_svelte_script(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_script = false;
    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("<script") {
            in_script = !trimmed.contains("</script");
            out.push('\n');
        } else if in_script && trimmed.starts_with("</script") {
            in_script = false;
            out.push('\n');
        } else if in_script {
            out.push_str(line);
            out.push('\n');
        } else {
            out.push('\n');
        }
    }
    out
}

/// Resolves an import specifier (`./dao`, `../services/userService.js`, `$lib/server/db`, `@/db`)
/// against the known files in the project.
fn resolve_module_spec(
    current_rel: &str,
    spec: &str,
    known_files: &HashSet<String>,
) -> Option<String> {
    let spec = spec.trim().trim_matches(['"', '\'', '`']);
    if spec.is_empty() {
        return None;
    }
    let mut base_candidates: Vec<String> = Vec::new();
    if spec.starts_with("./") || spec.starts_with("../") {
        let cur_dir = Path::new(current_rel)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        if let Some(joined) = normalize_rel(&cur_dir.join(spec)) {
            base_candidates.push(joined);
        }
    } else if let Some(rest) = spec.strip_prefix("$lib/") {
        if let Some(n) = normalize_rel(Path::new(&format!("src/lib/{rest}"))) {
            base_candidates.push(n);
        }
        if let Some(n) = normalize_rel(Path::new(&format!("lib/{rest}"))) {
            base_candidates.push(n);
        }
    } else {
        let rest = spec
            .strip_prefix("@/")
            .or_else(|| spec.strip_prefix("~/"))?;
        if let Some(n) = normalize_rel(Path::new(&format!("src/{rest}"))) {
            base_candidates.push(n);
        }
        if let Some(n) = normalize_rel(Path::new(rest)) {
            base_candidates.push(n);
        }
    }

    const EXTS: &[&str] = &[".ts", ".tsx", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs"];
    const INDEXES: &[&str] = &[
        "/index.ts",
        "/index.tsx",
        "/index.js",
        "/index.jsx",
        "/index.mts",
        "/index.mjs",
    ];
    for base in base_candidates {
        if known_files.contains(&base) {
            return Some(base);
        }
        // NodeNext TypeScript ESM imports write `import ... from './foo.js'` for `foo.ts`.
        let stem = base
            .strip_suffix(".js")
            .or_else(|| base.strip_suffix(".mjs"))
            .or_else(|| base.strip_suffix(".cjs"))
            .unwrap_or(&base);
        for ext in EXTS {
            let cand = format!("{stem}{ext}");
            if known_files.contains(&cand) {
                return Some(cand);
            }
        }
        for idx in INDEXES {
            let cand = format!("{base}{idx}");
            if known_files.contains(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn normalize_rel(path: &Path) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(s) => parts.push(s.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

fn resolve_fn_target(
    summaries: &HashMap<String, FileSummary>,
    file: &str,
    fn_key: &str,
) -> Option<(String, String)> {
    let mut cur_file = file.to_owned();
    let mut cur_fn = fn_key.to_owned();
    for _ in 0..3 {
        let sum = summaries.get(&cur_file)?;
        if sum.functions.contains_key(&cur_fn) {
            return Some((cur_file, cur_fn));
        }
        // Handle `ClassName.method` where `ClassName` is re-exported or default-exported.
        if let Some((prefix, method)) = cur_fn.split_once('.') {
            if let Some((t_file, t_sym)) = sum.reexports.get(prefix) {
                cur_file = t_file.clone();
                cur_fn = format!("{t_sym}.{method}");
                continue;
            }
            // Fallback: if `default.method` and the target file has a single class method `*.method`.
            if prefix == "default" {
                let suffix = format!(".{method}");
                let matches: Vec<&String> = sum
                    .functions
                    .keys()
                    .filter(|k| k.ends_with(&suffix))
                    .collect();
                if matches.len() == 1 {
                    return Some((cur_file, matches[0].clone()));
                }
            }
        } else if let Some((t_file, t_sym)) = sum.reexports.get(&cur_fn) {
            cur_file = t_file.clone();
            cur_fn = t_sym.clone();
            continue;
        }
        // Star re-export lookup.
        let mut found_star = None;
        for star_file in &sum.star_reexports {
            if let Some(star_sum) = summaries.get(star_file) {
                if star_sum.functions.contains_key(&cur_fn) {
                    found_star = Some((star_file.clone(), cur_fn.clone()));
                    break;
                }
            }
        }
        if let Some(hit) = found_star {
            return Some(hit);
        }
        return None;
    }
    None
}

fn compute_source_returners(summaries: &HashMap<String, FileSummary>) -> HashSet<(String, String)> {
    let mut set: HashSet<(String, String)> = HashSet::new();
    for (file, sum) in summaries {
        for (fn_key, fsum) in &sum.functions {
            if (fsum.return_bits & SRC_BIT) != 0 {
                set.insert((file.clone(), fn_key.clone()));
            }
        }
    }
    set
}

fn analyze_file(
    rel: &str,
    raw_src: &str,
    known_files: &HashSet<String>,
    source_returners: Option<&HashSet<(String, String)>>,
) -> FileSummary {
    let mut summary = FileSummary::default();
    let is_svelte = rel.ends_with(".svelte");
    let source_owned;
    let source = if is_svelte {
        source_owned = extract_svelte_script(raw_src);
        source_owned.as_str()
    } else {
        raw_src
    };
    let Some(lang) = poly_lang_for(rel) else {
        return summary;
    };
    let Some(tree) = parse_poly(lang, source) else {
        return summary;
    };
    let root = tree.root_node();

    // Step 1: Collect imports, re-exports, module instances, and class field/constructor DI types.
    collect_file_declarations(rel, source, root, known_files, &mut summary);

    // Step 2: Walk top-level statements, classes, and exported/internal functions to build summaries.
    let ctx = FileCtx {
        source,
        is_svelte_kit: is_svelte
            || rel.contains("+page")
            || rel.contains("+layout")
            || rel.contains("+server")
            || source.contains("@sveltejs/kit"),
        named_imports: &summary.named_imports,
        ns_imports: &summary.ns_imports,
        module_instances: &summary.module_instances,
        class_fields: &summary.class_fields,
        raw_imports: &summary.raw_imports,
        source_returners,
    };

    let mut functions: HashMap<String, FnSummary> = HashMap::new();
    let mut entry_edges: Vec<CallEdge> = Vec::new();

    walk_definitions(root, None, &ctx, &mut functions, &mut entry_edges);

    summary.functions = functions;
    summary.entry_edges = entry_edges;
    summary
}

fn text_of<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

fn collect_file_declarations(
    rel: &str,
    source: &str,
    root: Node<'_>,
    known_files: &HashSet<String>,
    summary: &mut FileSummary,
) {
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        match node.kind() {
            "import_statement" => {
                let Some(src_node) = node.child_by_field_name("source") else {
                    continue;
                };
                let spec = text_of(src_node, source).trim_matches(['"', '\'', '`']);
                summary.raw_imports.insert(spec.to_owned());
                let Some(target) = resolve_module_spec(rel, spec, known_files) else {
                    continue;
                };
                let mut ic = node.walk();
                for ch in node.named_children(&mut ic) {
                    if ch.kind() == "import_clause" {
                        extract_import_clause(ch, source, &target, summary);
                    }
                }
            }
            "export_statement" => {
                if let Some(src_node) = node.child_by_field_name("source") {
                    let spec = text_of(src_node, source).trim_matches(['"', '\'', '`']);
                    if let Some(target) = resolve_module_spec(rel, spec, known_files) {
                        let txt = text_of(node, source);
                        if txt.contains("export *") {
                            summary.star_reexports.push(target);
                        } else {
                            let mut ec = node.walk();
                            for ch in node.named_children(&mut ec) {
                                if ch.kind() == "export_clause" {
                                    let mut sc = ch.walk();
                                    for item in ch.named_children(&mut sc) {
                                        if item.kind() == "export_specifier" {
                                            let orig = item
                                                .child_by_field_name("name")
                                                .map(|n| text_of(n, source))
                                                .unwrap_or("");
                                            let alias = item
                                                .child_by_field_name("alias")
                                                .map(|n| text_of(n, source))
                                                .unwrap_or(orig);
                                            if !orig.is_empty() && !alias.is_empty() {
                                                summary.reexports.insert(
                                                    alias.to_owned(),
                                                    (target.clone(), orig.to_owned()),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    let mut ec = node.walk();
                    for ch in node.named_children(&mut ec) {
                        inspect_decl_for_instances_and_classes(
                            rel,
                            source,
                            ch,
                            known_files,
                            summary,
                        );
                    }
                }
            }
            _ => {
                inspect_decl_for_instances_and_classes(rel, source, node, known_files, summary);
            }
        }
    }
}

fn extract_import_clause(clause: Node<'_>, source: &str, target: &str, summary: &mut FileSummary) {
    let mut c = clause.walk();
    for part in clause.named_children(&mut c) {
        match part.kind() {
            "identifier" => {
                let name = text_of(part, source);
                if is_plain_ident(name) {
                    summary
                        .named_imports
                        .insert(name.to_owned(), (target.to_owned(), "default".to_owned()));
                    summary
                        .ns_imports
                        .insert(name.to_owned(), target.to_owned());
                }
            }
            "namespace_import" => {
                let mut nc = part.walk();
                for ch in part.named_children(&mut nc) {
                    if ch.kind() == "identifier" {
                        summary
                            .ns_imports
                            .insert(text_of(ch, source).to_owned(), target.to_owned());
                    }
                }
            }
            "named_imports" => {
                let mut nc = part.walk();
                for spec in part.named_children(&mut nc) {
                    if spec.kind() == "import_specifier" {
                        let orig = spec
                            .child_by_field_name("name")
                            .map(|n| text_of(n, source))
                            .unwrap_or("");
                        let local = spec
                            .child_by_field_name("alias")
                            .map(|n| text_of(n, source))
                            .unwrap_or(orig);
                        if !orig.is_empty() && !local.is_empty() {
                            summary
                                .named_imports
                                .insert(local.to_owned(), (target.to_owned(), orig.to_owned()));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn inspect_decl_for_instances_and_classes(
    rel: &str,
    source: &str,
    node: Node<'_>,
    known_files: &HashSet<String>,
    summary: &mut FileSummary,
) {
    match node.kind() {
        "lexical_declaration" | "variable_declaration" => {
            let mut vc = node.walk();
            for decl in node.named_children(&mut vc) {
                if decl.kind() != "variable_declarator" {
                    continue;
                }
                let Some(name_n) = decl.child_by_field_name("name") else {
                    continue;
                };
                let Some(val_n) = decl.child_by_field_name("value") else {
                    continue;
                };
                // CommonJS `const dao = require('./dao')` or `const { findUser } = require('./dao')`
                if val_n.kind() == "call_expression"
                    && val_n
                        .child_by_field_name("function")
                        .is_some_and(|f| text_of(f, source) == "require")
                {
                    if let Some(arg0) = val_n
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                    {
                        let spec = text_of(arg0, source).trim_matches(['"', '\'', '`']);
                        summary.raw_imports.insert(spec.to_owned());
                        if let Some(target) = resolve_module_spec(rel, spec, known_files) {
                            if name_n.kind() == "identifier" {
                                let local = text_of(name_n, source);
                                summary.ns_imports.insert(local.to_owned(), target.clone());
                                summary
                                    .named_imports
                                    .insert(local.to_owned(), (target, "default".to_owned()));
                            } else if name_n.kind() == "object_pattern" {
                                extract_cjs_destructured(name_n, source, &target, summary);
                            }
                        }
                    }
                } else if val_n.kind() == "new_expression" && name_n.kind() == "identifier" {
                    if let Some(ctor) = val_n.child_by_field_name("constructor") {
                        let cls = text_of(ctor, source).trim();
                        if is_plain_ident(cls) {
                            summary
                                .module_instances
                                .insert(text_of(name_n, source).to_owned(), cls.to_owned());
                        }
                    }
                }
            }
        }
        "class_declaration" => {
            collect_class_di_fields(node, source, summary);
        }
        _ => {}
    }
}

fn extract_cjs_destructured(pat: Node<'_>, source: &str, target: &str, summary: &mut FileSummary) {
    let mut c = pat.walk();
    for item in pat.named_children(&mut c) {
        match item.kind() {
            "shorthand_property_identifier_pattern" => {
                let name = text_of(item, source);
                if is_plain_ident(name) {
                    summary
                        .named_imports
                        .insert(name.to_owned(), (target.to_owned(), name.to_owned()));
                }
            }
            "pair_pattern" => {
                let orig = item
                    .child_by_field_name("key")
                    .map(|n| text_of(n, source))
                    .unwrap_or("");
                let local = item
                    .child_by_field_name("value")
                    .map(|n| text_of(n, source))
                    .unwrap_or("");
                if is_plain_ident(orig) && is_plain_ident(local) {
                    summary
                        .named_imports
                        .insert(local.to_owned(), (target.to_owned(), orig.to_owned()));
                }
            }
            _ => {}
        }
    }
}

fn collect_class_di_fields(class_node: Node<'_>, source: &str, summary: &mut FileSummary) {
    let cls_name = class_node
        .child_by_field_name("name")
        .map(|n| text_of(n, source))
        .unwrap_or("default");
    let Some(body) = class_node.child_by_field_name("body") else {
        return;
    };
    let fields = summary.class_fields.entry(cls_name.to_owned()).or_default();
    let mut bc = body.walk();
    for member in body.named_children(&mut bc) {
        match member.kind() {
            "public_field_definition" | "field_definition" => {
                let fname = member
                    .child_by_field_name("name")
                    .map(|n| text_of(n, source))
                    .unwrap_or("");
                if let Some(ty) = member.child_by_field_name("type") {
                    let cls = extract_simple_ts_type(text_of(ty, source));
                    if !fname.is_empty() && !cls.is_empty() {
                        fields.insert(fname.to_owned(), cls);
                    }
                } else if let Some(val) = member
                    .child_by_field_name("value")
                    .filter(|v| v.kind() == "new_expression")
                {
                    if let Some(ctor) = val.child_by_field_name("constructor") {
                        let cls = text_of(ctor, source).trim();
                        if !fname.is_empty() && is_plain_ident(cls) {
                            fields.insert(fname.to_owned(), cls.to_owned());
                        }
                    }
                }
            }
            "method_definition"
                if member
                    .child_by_field_name("name")
                    .is_some_and(|n| text_of(n, source) == "constructor") =>
            {
                if let Some(params) = member.child_by_field_name("parameters") {
                    let mut pc = params.walk();
                    for param in params.named_children(&mut pc) {
                        let ptxt = text_of(param, source);
                        if let Some((lhs, rhs)) = ptxt.split_once(':') {
                            let fname = lhs
                                .split_whitespace()
                                .last()
                                .unwrap_or("")
                                .trim_end_matches('?');
                            let cls = extract_simple_ts_type(rhs);
                            if is_plain_ident(fname) && !cls.is_empty() {
                                fields.insert(fname.to_owned(), cls);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn extract_simple_ts_type(raw: &str) -> String {
    let t = raw
        .trim()
        .trim_start_matches(':')
        .trim()
        .split(['<', '|', '&', '='])
        .next()
        .unwrap_or("")
        .trim();
    if t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        t.to_owned()
    } else {
        String::new()
    }
}

struct FileCtx<'a> {
    source: &'a str,
    is_svelte_kit: bool,
    named_imports: &'a HashMap<String, (String, String)>,
    ns_imports: &'a HashMap<String, String>,
    module_instances: &'a HashMap<String, String>,
    class_fields: &'a HashMap<String, HashMap<String, String>>,
    raw_imports: &'a HashSet<String>,
    source_returners: Option<&'a HashSet<(String, String)>>,
}

fn walk_definitions(
    node: Node<'_>,
    enclosing_class: Option<&str>,
    ctx: &FileCtx<'_>,
    functions: &mut HashMap<String, FnSummary>,
    entry_edges: &mut Vec<CallEdge>,
) {
    let mut cursor = node.walk();
    for ch in node.named_children(&mut cursor) {
        match ch.kind() {
            "export_statement" => {
                let is_default = text_of(ch, ctx.source)
                    .trim_start()
                    .starts_with("export default");
                let mut ec = ch.walk();
                for inner in ch.named_children(&mut ec) {
                    if is_function_node(inner.kind()) {
                        let name = inner
                            .child_by_field_name("name")
                            .map(|n| text_of(n, ctx.source))
                            .unwrap_or("default");
                        let sum = summarize_function(inner, enclosing_class, ctx);
                        if is_default && name != "default" {
                            functions.insert("default".to_owned(), clone_fn_summary(&sum));
                        }
                        functions.insert(name.to_owned(), sum);
                    } else if inner.kind() == "class_declaration" {
                        walk_class(inner, is_default, ctx, functions);
                    } else if matches!(inner.kind(), "lexical_declaration" | "variable_declaration")
                    {
                        walk_var_decl(inner, ctx, functions, entry_edges);
                    } else {
                        walk_definitions(inner, enclosing_class, ctx, functions, entry_edges);
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" => {
                if let Some(name) = ch
                    .child_by_field_name("name")
                    .map(|n| text_of(n, ctx.source))
                {
                    let sum = summarize_function(ch, enclosing_class, ctx);
                    functions.insert(name.to_owned(), sum);
                }
            }
            "class_declaration" => {
                walk_class(ch, false, ctx, functions);
            }
            "lexical_declaration" | "variable_declaration" => {
                walk_var_decl(ch, ctx, functions, entry_edges);
            }
            "expression_statement" => {
                // Route registrations `app.get('/x', (req, res) => ...)` and `exports.foo = ...`
                walk_expression_stmt(ch, ctx, functions, entry_edges);
            }
            _ => {}
        }
    }
}

fn clone_fn_summary(s: &FnSummary) -> FnSummary {
    FnSummary {
        param_sinks: s.param_sinks.clone(),
        edges: s.edges.clone(),
        return_bits: s.return_bits,
    }
}

fn walk_class(
    class_node: Node<'_>,
    is_default: bool,
    ctx: &FileCtx<'_>,
    functions: &mut HashMap<String, FnSummary>,
) {
    let cls_name = class_node
        .child_by_field_name("name")
        .map(|n| text_of(n, ctx.source))
        .unwrap_or("default");
    let Some(body) = class_node.child_by_field_name("body") else {
        return;
    };
    let mut bc = body.walk();
    for member in body.named_children(&mut bc) {
        if member.kind() == "method_definition" {
            let mname = member
                .child_by_field_name("name")
                .map(|n| text_of(n, ctx.source))
                .unwrap_or("");
            if mname.is_empty() || mname == "constructor" {
                continue;
            }
            let sum = summarize_function(member, Some(cls_name), ctx);
            if is_default && cls_name != "default" {
                functions.insert(format!("default.{mname}"), clone_fn_summary(&sum));
            }
            functions.insert(format!("{cls_name}.{mname}"), sum);
        } else if matches!(
            member.kind(),
            "public_field_definition" | "field_definition"
        ) {
            if let (Some(name_n), Some(val_n)) = (
                member.child_by_field_name("name"),
                member.child_by_field_name("value"),
            ) {
                if is_function_node(val_n.kind()) {
                    let mname = text_of(name_n, ctx.source);
                    let sum = summarize_function(val_n, Some(cls_name), ctx);
                    functions.insert(format!("{cls_name}.{mname}"), sum);
                }
            }
        }
    }
}

fn walk_var_decl(
    decl_stmt: Node<'_>,
    ctx: &FileCtx<'_>,
    functions: &mut HashMap<String, FnSummary>,
    entry_edges: &mut Vec<CallEdge>,
) {
    let mut c = decl_stmt.walk();
    for decl in decl_stmt.named_children(&mut c) {
        if decl.kind() != "variable_declarator" {
            continue;
        }
        let (Some(name_n), Some(val_n)) = (
            decl.child_by_field_name("name"),
            decl.child_by_field_name("value"),
        ) else {
            continue;
        };
        let name = text_of(name_n, ctx.source);
        if is_function_node(val_n.kind()) && is_plain_ident(name) {
            let sum = summarize_function(val_n, None, ctx);
            functions.insert(name.to_owned(), sum);
        } else if val_n.kind() == "object" && is_plain_ident(name) {
            // `export const userDao = { findById(id) { ... } }` or SvelteKit `export const actions = { ... }`
            let mut oc = val_n.walk();
            for prop in val_n.named_children(&mut oc) {
                match prop.kind() {
                    "method_definition" => {
                        let mname = prop
                            .child_by_field_name("name")
                            .map(|n| text_of(n, ctx.source))
                            .unwrap_or("");
                        if !mname.is_empty() {
                            let sum = summarize_function(prop, None, ctx);
                            if name == "actions" {
                                entry_edges.extend(sum.edges.clone());
                            }
                            functions.insert(format!("{name}.{mname}"), sum);
                        }
                    }
                    "pair" => {
                        let key = prop
                            .child_by_field_name("key")
                            .map(|n| text_of(n, ctx.source).trim_matches(['"', '\'']))
                            .unwrap_or("");
                        if let Some(val) = prop
                            .child_by_field_name("value")
                            .filter(|v| is_function_node(v.kind()))
                        {
                            let sum = summarize_function(val, None, ctx);
                            if name == "actions" {
                                entry_edges.extend(sum.edges.clone());
                            }
                            if !key.is_empty() {
                                functions.insert(format!("{name}.{key}"), sum);
                            }
                        }
                    }
                    _ => {}
                }
            }
        } else {
            // Scan any callback functions inside top-level initializer (e.g. `const r = createRoute(...)`)
            scan_nested_callbacks(val_n, ctx, entry_edges);
        }
    }
}

fn walk_expression_stmt(
    stmt: Node<'_>,
    ctx: &FileCtx<'_>,
    functions: &mut HashMap<String, FnSummary>,
    entry_edges: &mut Vec<CallEdge>,
) {
    let Some(expr) = stmt.named_child(0) else {
        return;
    };
    if expr.kind() == "assignment_expression" {
        if let (Some(lhs), Some(rhs)) = (
            expr.child_by_field_name("left"),
            expr.child_by_field_name("right"),
        ) {
            let ltxt = text_of(lhs, ctx.source).trim();
            if ltxt == "module.exports" {
                if is_function_node(rhs.kind()) {
                    functions.insert("default".to_owned(), summarize_function(rhs, None, ctx));
                    return;
                } else if rhs.kind() == "object" {
                    let mut oc = rhs.walk();
                    for prop in rhs.named_children(&mut oc) {
                        match prop.kind() {
                            "pair" => {
                                let k = prop
                                    .child_by_field_name("key")
                                    .map(|n| text_of(n, ctx.source))
                                    .unwrap_or("");
                                if let Some(v) = prop.child_by_field_name("value") {
                                    if is_function_node(v.kind()) && !k.is_empty() {
                                        functions
                                            .insert(k.to_owned(), summarize_function(v, None, ctx));
                                    } else if v.kind() == "identifier" {
                                        let orig = text_of(v, ctx.source);
                                        if orig != k {
                                            if let Some(existing) = functions.get(orig) {
                                                functions.insert(
                                                    k.to_owned(),
                                                    clone_fn_summary(existing),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            "method_definition" => {
                                let k = prop
                                    .child_by_field_name("name")
                                    .map(|n| text_of(n, ctx.source))
                                    .unwrap_or("");
                                if !k.is_empty() {
                                    functions
                                        .insert(k.to_owned(), summarize_function(prop, None, ctx));
                                }
                            }
                            _ => {}
                        }
                    }
                    return;
                }
            } else if let Some(name) = ltxt
                .strip_prefix("exports.")
                .or_else(|| ltxt.strip_prefix("module.exports."))
            {
                if is_plain_ident(name) && is_function_node(rhs.kind()) {
                    functions.insert(name.to_owned(), summarize_function(rhs, None, ctx));
                    return;
                }
            }
        }
    }
    scan_nested_callbacks(expr, ctx, entry_edges);
}

fn scan_nested_callbacks(node: Node<'_>, ctx: &FileCtx<'_>, entry_edges: &mut Vec<CallEdge>) {
    let mut stack = vec![node];
    while let Some(cur) = stack.pop() {
        if is_function_node(cur.kind()) {
            let sum = summarize_function(cur, None, ctx);
            entry_edges.extend(sum.edges);
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
}

struct FnAnalyzer<'a> {
    ctx: &'a FileCtx<'a>,
    enclosing_class: Option<&'a str>,
    vars: HashMap<String, FlowVal>,
    local_instances: HashMap<String, String>,
    normalized_vars: HashSet<String>,
    plain_responses: HashSet<String>,
    summary: FnSummary,
    steps: u32,
}

fn summarize_function(
    fn_node: Node<'_>,
    enclosing_class: Option<&str>,
    ctx: &FileCtx<'_>,
) -> FnSummary {
    let mut analyzer = FnAnalyzer {
        ctx,
        enclosing_class,
        vars: HashMap::new(),
        local_instances: HashMap::new(),
        normalized_vars: HashSet::new(),
        plain_responses: HashSet::new(),
        summary: FnSummary::default(),
        steps: 0,
    };
    analyzer.bind_params(fn_node);
    if let Some(body) = fn_node.child_by_field_name("body") {
        analyzer.exec_node(body);
    }
    analyzer.summary
}

impl<'a> FnAnalyzer<'a> {
    fn text(&self, node: Node<'_>) -> &'a str {
        text_of(node, self.ctx.source)
    }

    fn line_of(&self, node: Node<'_>) -> u64 {
        node.start_position().row as u64 + 1
    }

    fn bind_params(&mut self, fn_node: Node<'_>) {
        let mut param_nodes: Vec<Node<'_>> = Vec::new();
        if let Some(p) = fn_node.child_by_field_name("parameter") {
            param_nodes.push(p);
        } else if let Some(params) = fn_node.child_by_field_name("parameters") {
            let mut c = params.walk();
            for ch in params.named_children(&mut c) {
                if ch.kind() != "comment" {
                    param_nodes.push(ch);
                }
            }
        }
        for (idx, param) in param_nodes.into_iter().enumerate() {
            if idx > MAX_PARAM_INDEX {
                break;
            }
            let ptxt = self.text(param);
            // Skip numeric / boolean typed parameters.
            if let Some(ty) = param.child_by_field_name("type") {
                let ty_clean = self.text(ty).trim_start_matches(':').trim();
                if matches!(ty_clean, "number" | "boolean" | "bigint") {
                    continue;
                }
            }
            // Check framework source decorators / destructured handler parameters (NestJS, Next.js, SvelteKit).
            let is_source_param = js_ts::is_jsts_source_param(ptxt)
                || (self.ctx.is_svelte_kit && svelte::is_svelte_source_param(ptxt));
            let base_val = if is_source_param {
                FlowVal::SOURCE
            } else {
                FlowVal::param(idx)
            };

            let destructured = if self.ctx.is_svelte_kit {
                let s = svelte::svelte_source_destructured_bindings(ptxt);
                if s.is_empty() {
                    js_ts::jsts_source_destructured_bindings(ptxt)
                } else {
                    s
                }
            } else {
                js_ts::jsts_source_destructured_bindings(ptxt)
            };
            if !destructured.is_empty() {
                for name in destructured {
                    self.vars.insert(name, FlowVal::SOURCE);
                }
                continue;
            }

            let pat = param
                .child_by_field_name("pattern")
                .or_else(|| param.child_by_field_name("left"))
                .unwrap_or(param);
            self.bind_pattern(pat, base_val);
        }
    }

    fn bind_pattern(&mut self, pat: Node<'_>, val: FlowVal) {
        match pat.kind() {
            "identifier" => {
                let name = self.text(pat);
                if is_plain_ident(name) {
                    self.vars.insert(name.to_owned(), val);
                }
            }
            "shorthand_property_identifier_pattern" => {
                let name = self.text(pat);
                if is_plain_ident(name) {
                    self.vars.insert(name.to_owned(), val);
                }
            }
            "pair_pattern" => {
                if let Some(v) = pat.child_by_field_name("value") {
                    self.bind_pattern(v, val);
                }
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = pat.child_by_field_name("left") {
                    self.bind_pattern(l, val);
                }
            }
            "object_pattern" | "array_pattern" | "rest_pattern" => {
                let mut c = pat.walk();
                for ch in pat.named_children(&mut c) {
                    self.bind_pattern(ch, val);
                }
            }
            _ => {}
        }
    }

    fn exec_node(&mut self, node: Node<'_>) {
        self.steps += 1;
        if self.steps > 800 {
            return;
        }
        match node.kind() {
            "statement_block" | "program" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    self.exec_node(ch);
                }
            }
            "lexical_declaration" | "variable_declaration" => {
                let mut c = node.walk();
                for decl in node.named_children(&mut c) {
                    if decl.kind() == "variable_declarator" {
                        if let (Some(name_n), Some(val_n)) = (
                            decl.child_by_field_name("name"),
                            decl.child_by_field_name("value"),
                        ) {
                            if val_n.kind() == "new_expression" && name_n.kind() == "identifier" {
                                if let Some(ctor) = val_n.child_by_field_name("constructor") {
                                    let cls = self.text(ctor).trim();
                                    if is_plain_ident(cls) {
                                        self.local_instances
                                            .insert(self.text(name_n).to_owned(), cls.to_owned());
                                    }
                                }
                            }
                            let val = self.eval_expr(val_n);
                            if name_n.kind() == "identifier" && self.is_path_normalizer_call(val_n)
                            {
                                self.normalized_vars.insert(self.text(name_n).to_owned());
                            }
                            self.bind_pattern(name_n, val);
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
                if let Some(expr) = node.named_child(0) {
                    let val = self.eval_expr(expr);
                    self.summary.return_bits |= val.bits;
                }
            }
            "if_statement" => {
                let cond = node.child_by_field_name("condition");
                let cons = node.child_by_field_name("consequence");
                let alt = node.child_by_field_name("alternative");
                if let Some(c) = cond {
                    let _ = self.eval_expr(c);
                }
                // Guard refinement: `if (!safeGuard) return/throw;` sanitizes rest of block!
                let cons_exits = cons.is_some_and(|b| block_always_exits(b));
                if let Some(c) = cond {
                    if cons_exits && alt.is_none() {
                        // Execution continues AFTER `if` only when condition is FALSE.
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
                        // Join both branches conservatively.
                        for (k, v) in after_cons {
                            self.vars
                                .entry(k)
                                .and_modify(|cur| *cur = cur.join(v))
                                .or_insert(v);
                        }
                    } else {
                        for (k, v) in after_cons {
                            self.vars
                                .entry(k)
                                .and_modify(|cur| *cur = cur.join(v))
                                .or_insert(v);
                        }
                    }
                }
            }
            "try_statement" => {
                if let Some(b) = node.child_by_field_name("body") {
                    self.exec_node(b);
                }
                if let Some(h) = node.child_by_field_name("handler") {
                    self.exec_node(h);
                }
                if let Some(f) = node.child_by_field_name("finalizer") {
                    self.exec_node(f);
                }
            }
            "for_statement" | "for_in_statement" | "while_statement" | "do_statement"
            | "catch_clause" | "else_clause" | "switch_statement" | "switch_body"
            | "switch_case" | "switch_default" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if !is_function_node(ch.kind()) {
                        self.exec_node(ch);
                    }
                }
            }
            // Arrow function with concise expression body `const f = (id) => db.query(...)`
            _ => {
                let val = self.eval_expr(node);
                self.summary.return_bits |= val.bits;
            }
        }
    }

    fn apply_guard(&mut self, cond: Node<'_>, holds: bool) {
        let txt = self.text(cond).trim();
        let inner = txt
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(txt)
            .trim();
        let (negated, expr) = match inner.strip_prefix('!') {
            Some(rest) => (true, rest.trim()),
            None => (false, inner),
        };
        let effective = holds ^ negated;
        if !effective {
            return;
        }
        // Path containment guard: `resolved.startsWith(BASE_DIR)` or `isPathInside(resolved, base)`
        if let Some((var, _)) = expr.split_once(".startsWith(") {
            let var = var.trim();
            if is_plain_ident(var) && self.normalized_vars.contains(var) {
                if let Some(v) = self.vars.get_mut(var) {
                    *v = v.with_sanitized(CWE_MASK_PATH);
                }
                // Also mark parent path variables if normalized from them.
                for val in self.vars.values_mut() {
                    if val.bits != 0 {
                        *val = val.with_sanitized(CWE_MASK_PATH);
                    }
                }
                return;
            }
            // Relative redirect check: `url.startsWith('/') && !url.startsWith('//')`
            if is_plain_ident(var)
                && (expr.contains("startsWith('/')") || expr.contains("startsWith(\"/\")"))
                && (expr.contains("!=") || expr.contains("!"))
                && expr.contains("//")
            {
                if let Some(v) = self.vars.get_mut(var) {
                    *v = v.with_sanitized(CWE_MASK_REDIRECT);
                }
                return;
            }
        }
        // Allowlist check: `ALLOWED.includes(x)` / `ALLOWED.has(x)` / `allowedHosts.includes(url.hostname)`
        for pat in [".includes(", ".has("] {
            if let Some((_, rest)) = expr.split_once(pat) {
                if let Some(arg) = rest.split(')').next() {
                    let root = arg.trim().split('.').next().unwrap_or("");
                    if is_plain_ident(root) {
                        if let Some(v) = self.vars.get_mut(root) {
                            *v = v.with_sanitized(
                                CWE_MASK_REDIRECT
                                    | CWE_MASK_SSRF
                                    | CWE_MASK_PATH
                                    | CWE_MASK_SQLI
                                    | CWE_MASK_CMDI,
                            );
                        }
                    }
                }
            }
        }
        // Regex allowlist: `/^[a-z0-9_-]+$/i.test(x)`
        if expr.contains(".test(") && expr.contains("^") && expr.contains("$") {
            if let Some((_, rest)) = expr.split_once(".test(") {
                if let Some(arg) = rest.split(')').next() {
                    let var = arg.trim();
                    if is_plain_ident(var) {
                        if let Some(v) = self.vars.get_mut(var) {
                            *v = v.with_sanitized(CWE_MASK_ALL_INJECTION);
                        }
                    }
                }
            }
        }
    }

    fn is_path_normalizer_call(&self, node: Node<'_>) -> bool {
        if node.kind() != "call_expression" {
            return false;
        }
        let callee = node
            .child_by_field_name("function")
            .map(|n| self.text(n))
            .unwrap_or("");
        js_ts::is_jsts_path_normalizer(callee)
    }

    fn eval_expr(&mut self, node: Node<'_>) -> FlowVal {
        self.steps += 1;
        if self.steps > 800 {
            return FlowVal::CLEAN;
        }
        match node.kind() {
            "string" => FlowVal::CONST_STR,
            "number" | "true" | "false" | "null" | "undefined" | "regex" => FlowVal::CLEAN,
            "template_string" => {
                let mut has_sub = false;
                let mut acc = FlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "template_substitution" {
                        has_sub = true;
                        if let Some(inner) = ch.named_child(0) {
                            acc = acc.join(self.eval_expr(inner));
                        }
                    }
                }
                if !has_sub {
                    FlowVal::CONST_STR
                } else {
                    acc
                }
            }
            "identifier" => {
                let name = self.text(node);
                if self.ctx.is_svelte_kit && svelte::is_svelte_source_member(name) {
                    return FlowVal::SOURCE;
                }
                self.vars.get(name).copied().unwrap_or(FlowVal::CLEAN)
            }
            "member_expression" | "subscript_expression" => {
                let txt = self.text(node);
                if js_ts::is_jsts_source_member(txt)
                    || (self.ctx.is_svelte_kit && svelte::is_svelte_source_member(txt))
                {
                    return FlowVal::SOURCE;
                }
                if let Some(obj) = node.child_by_field_name("object") {
                    let prop = node
                        .child_by_field_name("property")
                        .map(|p| self.text(p))
                        .unwrap_or("");
                    if matches!(prop, "length" | "byteLength" | "size") {
                        return FlowVal::CLEAN;
                    }
                    return self.eval_expr(obj);
                }
                FlowVal::CLEAN
            }
            "parenthesized_expression"
            | "await_expression"
            | "as_expression"
            | "non_null_expression"
            | "satisfies_expression" => node
                .named_child(0)
                .map(|ch| self.eval_expr(ch))
                .unwrap_or(FlowVal::CLEAN),
            "binary_expression" => {
                let l = node
                    .child_by_field_name("left")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(FlowVal::CLEAN);
                let r = node
                    .child_by_field_name("right")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(FlowVal::CLEAN);
                l.join(r)
            }
            "ternary_expression" => {
                let a = node
                    .child_by_field_name("consequence")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(FlowVal::CLEAN);
                let b = node
                    .child_by_field_name("alternative")
                    .map(|n| self.eval_expr(n))
                    .unwrap_or(FlowVal::CLEAN);
                a.join(b)
            }
            "assignment_expression" => {
                let lhs = node.child_by_field_name("left");
                let rhs = node.child_by_field_name("right");
                let rval = rhs.map(|r| self.eval_expr(r)).unwrap_or(FlowVal::CLEAN);
                if let (Some(l), Some(r)) = (lhs, rhs) {
                    let ltxt = self.text(l);
                    let rtxt = self.text(r);
                    if let Some(hit) = js_ts::match_jsts_assignment_sink(ltxt, rtxt) {
                        if (rval.bits & ALL_PARAM_BITS) != 0 && rval.is_tainted_for(hit.mask) {
                            self.summary.param_sinks.push(ParamSink {
                                param_bits: rval.bits & ALL_PARAM_BITS,
                                sanitized_mask: rval.sanitized,
                                sink_mask: hit.mask,
                                sink: SinkObservation {
                                    line: self.line_of(node),
                                    cwe: hit.cwe,
                                    rule_id: hit.rule_id,
                                    message: hit.message,
                                },
                            });
                        }
                    }
                    if l.kind() == "identifier" {
                        self.vars.insert(ltxt.to_owned(), rval);
                    }
                }
                rval
            }
            "object" => {
                let mut acc = FlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "pair" => {
                            if let Some(v) = ch.child_by_field_name("value") {
                                acc = acc.join(self.eval_expr(v));
                            }
                        }
                        "shorthand_property_identifier" => {
                            let name = self.text(ch);
                            if let Some(&v) = self.vars.get(name) {
                                acc = acc.join(v);
                            }
                        }
                        "spread_element" => {
                            if let Some(inner) = ch.named_child(0) {
                                acc = acc.join(self.eval_expr(inner));
                            }
                        }
                        _ => {}
                    }
                }
                acc
            }
            "array" => {
                let mut acc = FlowVal::CLEAN;
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    acc = acc.join(self.eval_expr(ch));
                }
                acc
            }
            "call_expression" | "new_expression" => self.eval_call(node),
            _ => FlowVal::CLEAN,
        }
    }

    fn eval_call(&mut self, node: Node<'_>) -> FlowVal {
        let callee_node = node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("constructor"));
        let Some(callee_node) = callee_node else {
            return FlowVal::CLEAN;
        };
        let func_txt = self.text(callee_node).trim();
        let mname = callee_node
            .child_by_field_name("property")
            .map(|p| self.text(p))
            .unwrap_or(func_txt);
        let recv_val = callee_node
            .child_by_field_name("object")
            .map(|o| self.eval_expr(o))
            .unwrap_or(FlowVal::CLEAN);

        let mut arg_nodes: Vec<Node<'_>> = Vec::new();
        if let Some(args_n) = node.child_by_field_name("arguments") {
            if args_n.kind() == "template_string" {
                arg_nodes.push(args_n);
            } else {
                let mut c = args_n.walk();
                for ch in args_n.named_children(&mut c) {
                    arg_nodes.push(ch);
                }
            }
        }
        let arg_vals: Vec<FlowVal> = arg_nodes.iter().map(|&n| self.eval_expr(n)).collect();
        let raw_call = self.text(node);

        // 1. Check if this call is a security sink reachable via parameter taint!
        let raw_args: Vec<&str> = arg_nodes.iter().map(|&n| self.text(n)).collect();
        let abs_args: Vec<AbstractValue> = arg_vals
            .iter()
            .zip(arg_nodes.iter())
            .map(|(v, n)| v.to_abstract(self.text(*n)))
            .collect();
        super::response_type::note_content_type_set(
            &mut self.plain_responses,
            func_txt,
            mname,
            &abs_args,
            &raw_args,
        );
        let sink_hit = js_ts::match_jsts_sink(func_txt, mname, &abs_args, raw_call).or_else(|| {
            self.ctx
                .is_svelte_kit
                .then(|| svelte::match_svelte_sink(func_txt, mname, &abs_args, raw_call))
                .flatten()
        });
        if let Some(hit) = sink_hit {
            let is_plain_xss = hit.cwe == "CWE-79"
                && hit.scope != SinkArgScope::Unconditional
                && super::response_type::is_plain_response_set(&self.plain_responses, func_txt);
            let relevant_vals: Vec<FlowVal> = match hit.scope {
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
                    SinkArgScope::Index(i) => arg_nodes
                        .get(i)
                        .is_some_and(|n| js_ts::is_fixed_host_url_expr(self.text(*n))),
                    _ => arg_nodes
                        .first()
                        .is_some_and(|n| js_ts::is_fixed_host_url_expr(self.text(*n))),
                };
            if !is_fixed_ssrf && !is_plain_xss {
                for rv in relevant_vals {
                    if (rv.bits & ALL_PARAM_BITS) != 0 && rv.is_tainted_for(hit.mask) {
                        self.summary.param_sinks.push(ParamSink {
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

        // 2. Check cross-file call edges & source-returning helpers!
        let mut returns_cross_source = false;
        if let Some((target_file, target_fn)) = self.resolve_callee_target(func_txt, mname) {
            if self
                .ctx
                .source_returners
                .is_some_and(|sr| sr.contains(&(target_file.clone(), target_fn.clone())))
            {
                returns_cross_source = true;
            }
            let call_line = self.line_of(node);
            for (i, &av) in arg_vals.iter().enumerate() {
                if av.bits != 0 && i <= MAX_PARAM_INDEX {
                    self.summary.edges.push(CallEdge {
                        target_file: target_file.clone(),
                        target_fn: target_fn.clone(),
                        arg_index: i,
                        from_bits: av.bits,
                        sanitized_mask: av.sanitized,
                        call_line,
                    });
                }
            }
        }

        // 3. Evaluate return value of this call (sources, scalar coercions, sanitizers, pass-through).
        if returns_cross_source
            || js_ts::is_jsts_source_call(func_txt, mname)
            || (self.ctx.is_svelte_kit && svelte::is_svelte_source_call(func_txt, mname))
        {
            return FlowVal::SOURCE;
        }
        // Scalar coercions kill all injection taint.
        if matches!(
            func_txt,
            "parseInt"
                | "parseFloat"
                | "Number"
                | "Boolean"
                | "BigInt"
                | "Math.floor"
                | "Math.ceil"
                | "Math.round"
                | "Number.parseInt"
                | "Number.parseFloat"
        ) {
            return FlowVal::CLEAN;
        }
        if let Some(mask) = js_ts::jsts_sanitizer_mask(func_txt, mname, self.ctx.raw_imports)
            .or_else(|| {
                self.ctx
                    .is_svelte_kit
                    .then(|| svelte::svelte_sanitizer_mask(func_txt, mname, self.ctx.raw_imports))
                    .flatten()
            })
        {
            return arg_vals
                .first()
                .copied()
                .unwrap_or(recv_val)
                .with_sanitized(mask);
        }
        if matches!(func_txt, "encodeURIComponent" | "encodeURI") {
            return arg_vals
                .first()
                .copied()
                .unwrap_or(FlowVal::CLEAN)
                .with_sanitized(CWE_MASK_XSS);
        }
        // Pass-through string/path/URL helpers preserve taint.
        let mut combined = recv_val;
        for &av in &arg_vals {
            combined = combined.join(av);
        }
        if combined.bits != 0 {
            combined
        } else {
            FlowVal::CLEAN
        }
    }

    fn resolve_callee_target(&self, func_txt: &str, mname: &str) -> Option<(String, String)> {
        // Case A: Direct imported function `findUser(id)`
        if is_plain_ident(func_txt) {
            if let Some((file, sym)) = self.ctx.named_imports.get(func_txt) {
                return Some((file.clone(), sym.clone()));
            }
            return None;
        }
        // Case B: `this.userService.findUser(id)` (NestJS / Angular / TS class DI)
        if let Some(rest) = func_txt.strip_prefix("this.") {
            if let Some((field, method)) = rest.split_once('.') {
                if !method.contains('.') {
                    if let Some(cls_name) = self
                        .enclosing_class
                        .and_then(|c| self.ctx.class_fields.get(c))
                        .and_then(|fields| fields.get(field))
                    {
                        return self.resolve_class_method(cls_name, method);
                    }
                }
            }
        }
        // Case C: `recv.method(id)` (namespace import, default object, or class instance)
        if let Some((recv, method)) = func_txt.rsplit_once('.') {
            if is_plain_ident(recv) && is_plain_ident(method) {
                // Local or module-level `new ClassName()` instance
                if let Some(cls_name) = self
                    .local_instances
                    .get(recv)
                    .or_else(|| self.ctx.module_instances.get(recv))
                {
                    if let Some(target) = self.resolve_class_method(cls_name, method) {
                        return Some(target);
                    }
                }
                // Named import object/class `import { userDao } from './dao'` -> `userDao.findById`
                if let Some((file, sym)) = self.ctx.named_imports.get(recv) {
                    if sym == "default" {
                        return Some((file.clone(), method.to_owned()));
                    }
                    return Some((file.clone(), format!("{sym}.{method}")));
                }
                // Namespace / CJS module import `import * as dao from './dao'` -> `dao.findById`
                if let Some(file) = self.ctx.ns_imports.get(recv) {
                    return Some((file.clone(), method.to_owned()));
                }
            }
        }
        let _ = mname;
        None
    }

    fn resolve_class_method(&self, cls_name: &str, method: &str) -> Option<(String, String)> {
        if let Some((file, sym)) = self.ctx.named_imports.get(cls_name) {
            if sym == "default" {
                return Some((file.clone(), format!("{cls_name}.{method}")));
            }
            return Some((file.clone(), format!("{sym}.{method}")));
        }
        None
    }
}

fn block_always_exits(node: Node<'_>) -> bool {
    match node.kind() {
        "return_statement" | "throw_statement" => true,
        "statement_block" => {
            let mut c = node.walk();
            let exits = node
                .named_children(&mut c)
                .any(|ch| matches!(ch.kind(), "return_statement" | "throw_statement"));
            exits
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::{verify_sast_findings, VerifyOptions};
    use super::*;
    use crate::ReachState;

    fn run_js_project(files: &[(&str, &str)]) -> Vec<(String, u64, String, Option<ReachState>)> {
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
    fn detects_three_hop_ts_controller_service_dao_sqli_and_ignores_safe_parameterized() {
        let hits = run_js_project(&[
            (
                "routes/user.ts",
                r#"
import { getUserProfile, getSafeUser } from '../services/userService';
export function handleUser(req: any, res: any) {
  const id = req.query.id;
  getUserProfile(id);
  getSafeUser(id);
  getUserProfile("constant-admin");
}
"#,
            ),
            (
                "services/userService.ts",
                r#"
import { queryUserRaw, queryUserParam } from '../db/userDao';
export function getUserProfile(userId: string) {
  return queryUserRaw(userId);
}
export function getSafeUser(userId: string) {
  return queryUserParam(userId);
}
"#,
            ),
            (
                "db/userDao.ts",
                r#"
export function queryUserRaw(id: string) {
  return pool.query(`SELECT * FROM users WHERE id = '${id}'`);
}
export function queryUserParam(id: string) {
  return pool.query("SELECT * FROM users WHERE id = $1", [id]);
}
"#,
            ),
        ]);
        assert!(
            hits.iter().any(|(p, l, cwe, state)| p == "db/userDao.ts"
                && *l == 3
                && cwe == "CWE-89"
                && *state == Some(ReachState::FlowReported)),
            "expected cross-file SQLi on db/userDao.ts:3, got {hits:?}"
        );
        assert!(
            !hits
                .iter()
                .any(|(p, l, _, _)| p == "db/userDao.ts" && *l == 6),
            "parameterized query must not be flagged: {hits:?}"
        );
    }

    #[test]
    fn detects_nestjs_constructor_di_and_sveltekit_lib_cross_file_taint() {
        let hits = run_js_project(&[
            (
                "src/user.controller.ts",
                r#"
import { UserService } from './user.service';
export class UserController {
  constructor(private readonly userService: UserService) {}
  getUser(@Query('cmd') cmd: string) {
    return this.userService.runTool(cmd);
  }
}
"#,
            ),
            (
                "src/user.service.ts",
                r#"
import { exec } from 'child_process';
export class UserService {
  runTool(input: string) {
    return exec(`ls ${input}`);
  }
}
"#,
            ),
            (
                "src/routes/search/+page.server.ts",
                r#"
import { searchDb } from '$lib/server/db';
export async function load({ url }: any) {
  const q = url.searchParams.get('q');
  return { rows: await searchDb(q), rawBanner: q };
}
"#,
            ),
            (
                "src/routes/search/+page.svelte",
                r#"<script>
  export let data;
</script>
<div>{@html data.rawBanner}</div>
"#,
            ),
            (
                "src/lib/server/db.ts",
                r#"
import { sql } from 'drizzle-orm';
export async function searchDb(term: string) {
  return db.execute(sql.raw("SELECT * FROM items WHERE name = '" + term + "'"));
}
"#,
            ),
        ]);
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "src/user.service.ts" && *l == 5 && cwe == "CWE-78"),
            "expected NestJS DI CMDi, got {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "src/lib/server/db.ts" && *l == 4 && cwe == "CWE-89"),
            "expected SvelteKit $lib SQLi, got {hits:?}"
        );
        assert!(
            hits.iter()
                .any(|(p, l, cwe, _)| p == "src/routes/search/+page.svelte"
                    && *l == 4
                    && cwe == "CWE-79"),
            "expected SvelteKit +page.server.ts -> +page.svelte {{@html}} XSS, got {hits:?}"
        );
    }

    #[test]
    fn sanitized_cross_file_calls_produce_zero_false_positives() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            (
                "routes/safe.ts",
                r#"
import DOMPurify from 'dompurify';
import { renderHtml, readUpload } from '../lib/helpers';
export function handler(req: any, res: any) {
  renderHtml(res, DOMPurify.sanitize(req.query.bio));
  readUpload(String(parseInt(req.query.id, 10)));
}
"#,
            ),
            (
                "lib/helpers.ts",
                r#"
import fs from 'fs';
import path from 'path';
export function renderHtml(res: any, html: string) {
  res.send(html);
}
export function readUpload(name: string) {
  const full = path.resolve('/srv/uploads', name);
  if (!full.startsWith('/srv/uploads/')) return null;
  return fs.readFileSync(full);
}
"#,
            ),
        ];
        for (rel, src) in files {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, src).unwrap();
        }
        let target_files: Vec<(String, PathBuf)> = files
            .iter()
            .map(|(r, _)| ((*r).to_owned(), dir.path().join(r)))
            .collect();
        let hits = cross_file_sinks(dir.path(), &target_files, &VerifyOptions::default(), None);
        assert!(
            hits.is_empty(),
            "expected zero FPs on sanitized flows, got {hits:?}"
        );
    }
}
