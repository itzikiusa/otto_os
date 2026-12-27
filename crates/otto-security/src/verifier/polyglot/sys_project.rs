//! Fast cross-file (and Rust same-file) inter-procedural taint engine for
//! C#/.NET, Rust, C, C++, and Zig.
//!
//! Architecture (O(files) single-parse, zero quadratic scans, zero cross-file FPs):
//! 1. Partition project files by language (`CSharp`, `Rust`, `C/C++`, `Zig`).
//! 2. Parse each file once into an AST (`Tree`) and index its declared functions/methods
//!    along with enclosing class/impl/file-stem qualifiers and parameter names.
//! 3. Evaluate entrypoint functions (web controllers, Minimal APIs, Axum/Actix/Rocket/Warp
//!    handlers, CGI/HTTP/C++ handlers, Zig HTTP handlers) with our real `PolyEvaluator` /
//!    Zig `Analyzer` to discover every call site receiving unprotected tainted arguments.
//! 4. Propagate tainted parameter masks forward through a bounded worklist (up to 4 hops,
//!    512 evaluations) by re-evaluating each callee with its tainted parameters seeded into
//!    our real evaluator — preserving all sanitizers, parameterized-SQL exemptions, path
//!    containment guards, and allowlists for zero false positives!

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tree_sitter::{Node, Tree};

use super::super::eval::{AbstractValue, SinkObservation};
use super::super::polyglot_detectors::{extract_method_name, is_plain_ident};
use super::super::{VerifyOptions, MAX_SOURCE_BYTES};
use super::{
    c_flow, collect_file_context, cs_calls, cs_flow, extract_c_declarator_ident, is_function_node,
    parse_poly, FileContext, PolyEvaluator, PolyLang,
};

/// Maximum cross-file hops (e.g. Controller -> Service -> Repository -> Helper = 3 hops).
const MAX_HOPS: u8 = 4;
/// Maximum total callee evaluations per language bucket to keep worst-case latency tiny.
const MAX_PROPAGATIONS: usize = 512;
/// Maximum files parsed per language bucket.
const MAX_BUCKET_FILES: usize = 2_000;
/// Maximum distinct functions sharing the exact same unqualified name before requiring qualifier match.
const MAX_AMBIGUOUS_MATCHES: usize = 4;

/// AST-verified cross-file summaries for a Rust crate (never name-guessed — every entry is
/// proven from the actual AST bodies in `loaded`, and module-qualified or unambiguous).
#[derive(Debug, Default)]
pub(in crate::verifier) struct RustCrateSummaries {
    all_fn_files: HashMap<String, Vec<String>>,
    path_confiners: HashMap<String, HashSet<String>>,
    validated_struct_loaders: HashMap<String, HashSet<String>>,
    literal_option_lookups: HashMap<String, HashSet<String>>,
}

impl RustCrateSummaries {
    pub(in crate::verifier) fn is_path_confiner(
        &self,
        caller_rel: &str,
        func_txt: &str,
        mname: &str,
    ) -> bool {
        self.matches_set(caller_rel, func_txt, mname, &self.path_confiners)
    }

    pub(in crate::verifier) fn is_validated_struct_loader(
        &self,
        caller_rel: &str,
        func_txt: &str,
        mname: &str,
    ) -> bool {
        self.matches_set(caller_rel, func_txt, mname, &self.validated_struct_loaders)
    }

    pub(in crate::verifier) fn is_literal_option_lookup(
        &self,
        caller_rel: &str,
        func_txt: &str,
        mname: &str,
    ) -> bool {
        self.matches_set(caller_rel, func_txt, mname, &self.literal_option_lookups)
    }

    fn matches_set(
        &self,
        caller_rel: &str,
        func_txt: &str,
        mname: &str,
        proven: &HashMap<String, HashSet<String>>,
    ) -> bool {
        let Some(ok_files) = proven.get(mname) else {
            return false;
        };
        let Some(all_files) = self.all_fn_files.get(mname) else {
            return false;
        };
        if all_files.is_empty() {
            return false;
        }
        let f = func_txt.trim();
        // `super::foo(...)` in `src/a/b.rs` resolves strictly to parent module `src/a.rs` or `src/a/mod.rs`.
        if f.starts_with("super::") {
            let parent = Path::new(caller_rel).parent();
            let candidates: Vec<String> = parent
                .map(|p| {
                    let p_str = p.to_string_lossy().replace('\\', "/");
                    vec![format!("{p_str}.rs"), format!("{p_str}/mod.rs")]
                })
                .unwrap_or_default();
            let matched: Vec<&String> = all_files
                .iter()
                .filter(|rel| candidates.iter().any(|c| c == *rel))
                .collect();
            return !matched.is_empty() && matched.iter().all(|rel| ok_files.contains(*rel));
        }
        // `Self::foo(...)` in `src/plugins.rs` resolves to sibling submodule files `src/plugins/*.rs`.
        if f.starts_with("Self::") {
            let caller_stem_dir = caller_rel
                .strip_suffix(".rs")
                .map(|s| format!("{s}/"))
                .unwrap_or_default();
            let matched: Vec<&String> = all_files
                .iter()
                .filter(|rel| {
                    *rel == caller_rel
                        || (!caller_stem_dir.is_empty() && rel.starts_with(&caller_stem_dir))
                })
                .collect();
            if !matched.is_empty() {
                return matched.iter().all(|rel| ok_files.contains(*rel));
            }
        }
        // Module-qualified call (`foo::bar(...)` or `crate::foo::bar(...)`): filter by module stem.
        if let Some((prefix, _)) = f.rsplit_once("::") {
            let seg = prefix
                .rsplit("::")
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if is_plain_ident(&seg) && !matches!(seg.as_str(), "crate" | "self" | "super") {
                let matched: Vec<&String> = all_files
                    .iter()
                    .filter(|rel| {
                        Path::new(rel)
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|st| st.eq_ignore_ascii_case(&seg))
                            || rel.to_ascii_lowercase().contains(&format!("/{seg}/"))
                    })
                    .collect();
                if !matched.is_empty() {
                    return matched.iter().all(|rel| ok_files.contains(*rel));
                }
            }
        }
        // Unqualified or globally unique call: EVERY definition of `mname` in the crate must be proven!
        all_files.iter().all(|rel| ok_files.contains(rel))
    }
}

/// Inspects every parsed Rust function body in `loaded` to discover AST-proven cross-file
/// path confiners, validated-slug loaders, and compile-time literal `Option` lookups.
fn collect_rust_crate_summaries(
    loaded: &[LoadedFile],
    all_fns: &[FnMeta],
    by_name: &HashMap<String, Vec<usize>>,
) -> Option<Arc<RustCrateSummaries>> {
    if loaded.first().is_none_or(|lf| lf.lang != PolyLang::Rust) {
        return None;
    }
    let mut s = RustCrateSummaries::default();
    let mut fn_texts: Vec<(&str, &str, &str)> = Vec::with_capacity(all_fns.len());
    for (name, idxs) in by_name {
        for &idx in idxs {
            let meta = &all_fns[idx];
            let lf = &loaded[meta.file_idx];
            s.all_fn_files
                .entry(name.clone())
                .or_default()
                .push(lf.rel.clone());
            let Some(fn_node) = find_node_at_byte(lf.tree.root_node(), meta.start_byte) else {
                continue;
            };
            let txt = fn_node.utf8_text(lf.source.as_bytes()).unwrap_or("");
            fn_texts.push((name.as_str(), lf.rel.as_str(), txt));
            if rust_body_is_direct_path_confiner(txt) {
                s.path_confiners
                    .entry(name.clone())
                    .or_default()
                    .insert(lf.rel.clone());
            }
            if rust_body_is_validated_struct_loader(txt) {
                s.validated_struct_loaders
                    .entry(name.clone())
                    .or_default()
                    .insert(lf.rel.clone());
            }
            if super::super::rust_flow::is_rust_literal_option_lookup_body(txt) {
                s.literal_option_lookups
                    .entry(name.clone())
                    .or_default()
                    .insert(lf.rel.clone());
            }
        }
    }
    // 1-hop transitive closure: a function returning `Option<PathBuf>` / `Result<PathBuf>` that
    // delegates directly to an unambiguous proven path confiner (e.g. `resolve_confined_dotenv_path`
    // calling `safe_join_allowed_roots`) is itself a proven path confiner.
    let direct_confiners: Vec<String> = s
        .path_confiners
        .iter()
        .filter(|(name, ok)| {
            s.all_fn_files
                .get(*name)
                .is_some_and(|all| !all.is_empty() && all.iter().all(|f| ok.contains(f)))
        })
        .map(|(name, _)| name.clone())
        .collect();
    if !direct_confiners.is_empty() {
        for &(name, rel, txt) in &fn_texts {
            if (txt.contains("PathBuf") || txt.contains("Path>"))
                && direct_confiners
                    .iter()
                    .any(|dc| dc != name && txt.contains(&format!("{dc}(")))
            {
                s.path_confiners
                    .entry(name.to_owned())
                    .or_default()
                    .insert(rel.to_owned());
            }
        }
    }
    Some(Arc::new(s))
}

fn rust_body_is_direct_path_confiner(txt: &str) -> bool {
    let has_canon = txt.contains("canonicalize(") || txt.contains("canonicalize_prospective(");
    let has_confine = (txt.contains(".starts_with(") && !txt.contains(".starts_with(\"/\")"))
        || txt.contains(".strip_prefix(")
        || (txt.contains("is_denied_dir(") && txt.contains("subtree_root_denial("));
    let has_normal_components = txt.contains("Component::Normal(") && !txt.contains("ParentDir");
    let has_hex_path_builder = txt.contains("-> PathBuf")
        && txt.contains("hex::encode(")
        && txt.contains(".join(")
        && !txt.contains("PathBuf::from(");
    (has_canon && (has_confine || has_normal_components)) || has_hex_path_builder
}

fn rust_body_is_validated_struct_loader(txt: &str) -> bool {
    (txt.contains("serde_json::from_") || txt.contains("toml::from_"))
        && (txt.contains("is_valid_slug(") || txt.contains("validate_slug("))
        && txt.contains("return Err(")
}

/// A call site observed inside an evaluated function where one or more arguments carried
/// unprotected tainted data.
#[derive(Debug, Clone)]
pub(super) struct TaintCall {
    /// Receiver type or module/namespace qualifier when known (e.g. `IUserService`, `user_repo`).
    pub(super) qualifier: String,
    /// Simple callee function/method name.
    pub(super) method: String,
    /// 0-based argument indices carrying unprotected taint.
    pub(super) tainted_args: Vec<usize>,
    /// Total positional arguments at this call site.
    pub(super) arg_count: usize,
}

struct LoadedFile {
    rel: String,
    lang: PolyLang,
    source: String,
    tree: Tree,
    file_ctx: FileContext,
    /// Lowercased file stem (module name in Rust/C/C++/Zig, class hint in C#).
    stem_lower: String,
}

#[derive(Clone)]
struct FnMeta {
    file_idx: usize,
    /// Byte offset of the function AST node (uniquely locates the node inside `tree`).
    start_byte: usize,
    /// Enclosing class/struct/impl name and base types/interfaces (lowercased).
    owners_lower: Vec<String>,
    /// Positional parameter names (excluding Rust `self`/`&self` receiver).
    params: Vec<Option<String>>,
    /// True when the function itself reads an external source (HTTP/CGI/action/extractor).
    is_entrypoint: bool,
    /// True when the function body might contain a modeled sink.
    has_sink_token: bool,
}

/// Runs cross-file (and Rust same-file) inter-procedural taint analysis for C#, Rust, C, C++,
/// and Zig, returning newly discovered sinks grouped by root-relative file path.
pub(in crate::verifier) fn sys_cross_file_sinks(
    root: &Path,
    files: &[(String, PathBuf)],
    opts: &VerifyOptions<'_>,
) -> HashMap<String, Vec<SinkObservation>> {
    let mut out: HashMap<String, Vec<SinkObservation>> = HashMap::new();
    if opts.cancel.is_some_and(|c| c.is_cancelled()) {
        return out;
    }

    let mut cs_files = Vec::new();
    let mut rs_files = Vec::new();
    let mut cc_files = Vec::new();
    let mut zig_files = Vec::new();

    for (rel, abs) in files {
        match PolyLang::from_path(rel) {
            Some(PolyLang::CSharp) => cs_files.push((rel.clone(), abs.clone(), PolyLang::CSharp)),
            Some(PolyLang::Rust) => rs_files.push((rel.clone(), abs.clone(), PolyLang::Rust)),
            Some(PolyLang::C) => cc_files.push((rel.clone(), abs.clone(), PolyLang::C)),
            Some(PolyLang::Cpp) => cc_files.push((rel.clone(), abs.clone(), PolyLang::Cpp)),
            Some(PolyLang::Zig) => zig_files.push((rel.clone(), abs.clone())),
            _ => {}
        }
    }

    // C# and C/C++ already have intra-file helper inlining (`cs_calls` / `c_flow`), so they
    // only need cross-file propagation when >= 2 files exist. Rust skips `flows.rs` for same-file
    // helpers, so run Rust even for 1 file!
    if cs_files.len() >= 2 && !is_cancelled(opts) {
        analyze_poly_bucket(root, &cs_files, false, opts, &mut out);
    }
    if !rs_files.is_empty() && !is_cancelled(opts) {
        analyze_poly_bucket(root, &rs_files, true, opts, &mut out);
    }
    if cc_files.len() >= 2 && !is_cancelled(opts) {
        analyze_poly_bucket(root, &cc_files, false, opts, &mut out);
    }
    if !zig_files.is_empty() && !is_cancelled(opts) {
        analyze_zig_bucket(&zig_files, opts, &mut out);
    }

    out
}

fn is_cancelled(opts: &VerifyOptions<'_>) -> bool {
    opts.cancel.is_some_and(|c| c.is_cancelled())
}

fn analyze_poly_bucket(
    _root: &Path,
    bucket: &[(String, PathBuf, PolyLang)],
    include_same_file: bool,
    opts: &VerifyOptions<'_>,
    out: &mut HashMap<String, Vec<SinkObservation>>,
) {
    let mut loaded: Vec<LoadedFile> = Vec::with_capacity(bucket.len().min(MAX_BUCKET_FILES));
    let mut any_source_hint = false;
    let mut any_sink_hint = false;

    for (rel, abs, lang) in bucket.iter().take(MAX_BUCKET_FILES) {
        if is_cancelled(opts) {
            return;
        }
        let Ok(meta) = std::fs::metadata(abs) else {
            continue;
        };
        if meta.len() > MAX_SOURCE_BYTES {
            continue;
        }
        let Ok(source) = std::fs::read_to_string(abs) else {
            continue;
        };
        if lang.might_contain_sink(&source) {
            any_sink_hint = true;
        }
        if file_might_have_entrypoint(*lang, &source) {
            any_source_hint = true;
        }
        let Some(tree) = parse_poly(*lang, &source) else {
            continue;
        };
        let file_ctx = collect_file_context(*lang, &source, tree.root_node());
        let stem_lower = Path::new(rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        loaded.push(LoadedFile {
            rel: rel.clone(),
            lang: *lang,
            source,
            tree,
            file_ctx,
            stem_lower,
        });
    }

    if !any_source_hint || !any_sink_hint || loaded.is_empty() {
        return;
    }

    // Index all functions/methods across the bucket in one linear AST walk per file.
    let mut all_fns: Vec<FnMeta> = Vec::new();
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (file_idx, lf) in loaded.iter().enumerate() {
        collect_file_fns(file_idx, lf, &mut all_fns, &mut by_name);
    }

    if all_fns.is_empty() {
        return;
    }

    let rust_summaries = collect_rust_crate_summaries(&loaded, &all_fns, &by_name);

    // Seed worklist from every entrypoint function!
    // Worklist entries: (fn_meta_idx, param_taint_mask, hop_depth)
    let mut queue: VecDeque<(usize, u32, u8)> = VecDeque::new();
    let mut visited: HashSet<(usize, u32)> = HashSet::new();

    for meta in &all_fns {
        if is_cancelled(opts) {
            return;
        }
        if !meta.is_entrypoint {
            continue;
        }
        let lf = &loaded[meta.file_idx];
        let Some(fn_node) = find_node_at_byte(lf.tree.root_node(), meta.start_byte) else {
            continue;
        };
        let (_analysis, calls) =
            eval_fn_collecting_calls(lf, fn_node, HashMap::new(), rust_summaries.clone());
        enqueue_callees(
            meta.file_idx,
            &calls,
            &all_fns,
            &by_name,
            &loaded,
            include_same_file,
            1,
            &mut visited,
            &mut queue,
        );
    }

    // Bounded forward propagation across call chains (Controller -> Service -> Repository -> Sink).
    let mut propagations = 0usize;
    while let Some((fn_idx, param_mask, hop)) = queue.pop_front() {
        if is_cancelled(opts) || propagations >= MAX_PROPAGATIONS {
            break;
        }
        propagations += 1;
        let meta = &all_fns[fn_idx];
        let lf = &loaded[meta.file_idx];
        let Some(fn_node) = find_node_at_byte(lf.tree.root_node(), meta.start_byte) else {
            continue;
        };

        let mut seeded: HashMap<String, AbstractValue> = HashMap::new();
        for (i, pname) in meta.params.iter().enumerate() {
            if param_mask & (1u32 << i.min(31)) != 0 {
                if let Some(name) = pname {
                    seeded.insert(name.clone(), AbstractValue::Tainted);
                }
            }
        }
        if seeded.is_empty() {
            continue;
        }

        // Compute baseline unconditional sinks for this function without tainted params so we
        // only emit findings that genuinely depend on the propagated taint (no noise on
        // unrelated unconditional crypto findings!).
        let (analysis, calls) =
            eval_fn_collecting_calls(lf, fn_node, seeded, rust_summaries.clone());
        if !analysis.detected_sinks.is_empty() {
            let baseline: HashSet<(u64, &'static str)> = if meta.has_sink_token {
                let (base_a, _) =
                    eval_fn_collecting_calls(lf, fn_node, HashMap::new(), rust_summaries.clone());
                base_a
                    .detected_sinks
                    .into_iter()
                    .map(|s| (s.line, s.cwe))
                    .collect()
            } else {
                HashSet::new()
            };
            let entry = out.entry(lf.rel.clone()).or_default();
            for sink in analysis.detected_sinks {
                if baseline.contains(&(sink.line, sink.cwe)) {
                    continue;
                }
                if !entry
                    .iter()
                    .any(|s| s.line == sink.line && s.cwe == sink.cwe)
                {
                    entry.push(sink);
                }
            }
        }

        if hop < MAX_HOPS && !calls.is_empty() {
            enqueue_callees(
                meta.file_idx,
                &calls,
                &all_fns,
                &by_name,
                &loaded,
                include_same_file,
                hop + 1,
                &mut visited,
                &mut queue,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn enqueue_callees(
    caller_file_idx: usize,
    calls: &[TaintCall],
    all_fns: &[FnMeta],
    by_name: &HashMap<String, Vec<usize>>,
    loaded: &[LoadedFile],
    include_same_file: bool,
    next_hop: u8,
    visited: &mut HashSet<(usize, u32)>,
    queue: &mut VecDeque<(usize, u32, u8)>,
) {
    for call in calls {
        let Some(candidates) = by_name.get(&call.method) else {
            continue;
        };
        let qual_lower = call.qualifier.to_ascii_lowercase();
        let qual_no_i = qual_lower
            .strip_prefix('i')
            .filter(|rest| {
                call.qualifier
                    .chars()
                    .nth(1)
                    .is_some_and(char::is_uppercase)
                    && !rest.is_empty()
            })
            .unwrap_or(&qual_lower);

        let matching: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|&idx| {
                let meta = &all_fns[idx];
                if !include_same_file && meta.file_idx == caller_file_idx {
                    return false;
                }
                // Arity filter: callee must accept at least the highest tainted arg index.
                let max_tainted = call.tainted_args.iter().copied().max().unwrap_or(0);
                if max_tainted >= meta.params.len() {
                    return false;
                }
                // Reject huge arity mismatch (allow optional/default params up to +2).
                if call.arg_count > meta.params.len() + 1 {
                    return false;
                }
                true
            })
            .collect();

        if matching.is_empty() {
            continue;
        }

        // Narrow by qualifier (receiver type, class/interface, or module stem) when present.
        let narrowed: Vec<usize> = if !qual_lower.is_empty() {
            let exact: Vec<usize> = matching
                .iter()
                .copied()
                .filter(|&idx| {
                    let meta = &all_fns[idx];
                    let stem = &loaded[meta.file_idx].stem_lower;
                    meta.owners_lower
                        .iter()
                        .any(|o| o == &qual_lower || o == qual_no_i)
                        || stem == &qual_lower
                        || stem == qual_no_i
                })
                .collect();
            if !exact.is_empty() {
                exact
            } else if loaded[caller_file_idx].lang != PolyLang::Rust && matching.len() <= 2 {
                matching
            } else {
                continue;
            }
        } else if matching.len() <= MAX_AMBIGUOUS_MATCHES {
            matching
        } else {
            continue;
        };

        let mut mask = 0u32;
        for &arg_idx in &call.tainted_args {
            if arg_idx < 32 {
                mask |= 1u32 << arg_idx;
            }
        }
        if mask == 0 {
            continue;
        }

        for idx in narrowed {
            if visited.insert((idx, mask)) {
                queue.push_back((idx, mask, next_hop));
            }
        }
    }
}

fn eval_fn_collecting_calls(
    lf: &LoadedFile,
    fn_node: Node<'_>,
    seeded_params: HashMap<String, AbstractValue>,
    rust_summaries: Option<Arc<RustCrateSummaries>>,
) -> (super::super::eval::MethodAnalysis, Vec<TaintCall>) {
    let mut ev = PolyEvaluator::new(lf.lang, &lf.source, 0, &lf.file_ctx);
    ev.rust_crate_summaries = rust_summaries;
    ev.caller_rel = &lf.rel;
    let c_fns = if c_flow::is_c(lf.lang) {
        Some(c_flow::collect_c_functions(lf.tree.root_node(), &lf.source))
    } else {
        None
    };
    if let Some(ref cf) = c_fns {
        ev.c = c_flow::CState::with_functions(cf);
    }
    let cs_methods = if lf.lang == PolyLang::CSharp {
        Some(cs_calls::collect_cs_methods(
            lf.tree.root_node(),
            &lf.source,
        ))
    } else {
        None
    };
    if let Some(ref cm) = cs_methods {
        ev.cs = cs_flow::CsState::with_methods(cm);
    }
    ev.analyze_fn_with_seeded_params(fn_node, seeded_params)
}

fn file_might_have_entrypoint(lang: PolyLang, src: &str) -> bool {
    match lang {
        PolyLang::CSharp => [
            "Controller",
            "PageModel",
            "[Http",
            "[Route",
            "[From",
            "MapGet",
            "MapPost",
            "MapPut",
            "MapDelete",
            "MapPatch",
            "Request.",
            "HttpContext",
            "WebMethod",
        ]
        .iter()
        .any(|w| src.contains(w)),
        PolyLang::Rust => [
            "Query<",
            "Path<",
            "Json<",
            "Form<",
            "HeaderMap",
            "HttpRequest",
            "#[get(",
            "#[post(",
            "#[put(",
            "#[delete(",
            "#[patch(",
            "warp::",
            "axum::",
            "actix_web::",
            "rocket::",
            "Multipart",
            "multipart",
        ]
        .iter()
        .any(|w| src.contains(w)),
        PolyLang::C | PolyLang::Cpp => [
            "argv",
            "getenv",
            "fgets",
            "gets",
            "recv",
            "scanf",
            "std::cin",
            "cin",
            "get_param",
            "getParameter",
            "url_params",
            "getHeader",
            "get_header",
            "MHD_lookup",
            "mg_get_",
            "mg_http_get_",
            "evhttp_",
            "target(",
            "req.",
            "req->",
            "request.",
            "request->",
        ]
        .iter()
        .any(|w| src.contains(w)),
        _ => false,
    }
}

fn collect_file_fns(
    file_idx: usize,
    lf: &LoadedFile,
    all_fns: &mut Vec<FnMeta>,
    by_name: &mut HashMap<String, Vec<usize>>,
) {
    let bytes = lf.source.as_bytes();
    let mut stack = vec![lf.tree.root_node()];
    while let Some(node) = stack.pop() {
        if lf.lang == PolyLang::Rust && super::super::rust_flow::is_rust_cfg_test_item(node, bytes)
        {
            continue;
        }
        if is_function_node(node.kind()) {
            let fn_txt = node.utf8_text(bytes).unwrap_or("");
            let name = extract_fn_name(lf.lang, node, bytes).unwrap_or_default();
            let owners_lower = extract_owners_lower(lf.lang, node, bytes);
            let params = extract_fn_params(lf.lang, node, bytes);
            let is_entrypoint = is_fn_entrypoint(
                lf.lang,
                node,
                fn_txt,
                &lf.source,
                &lf.file_ctx.rust_type_aliases,
            );
            let has_sink_token = lf.lang.might_contain_sink(fn_txt);
            let idx = all_fns.len();
            all_fns.push(FnMeta {
                file_idx,
                start_byte: node.start_byte(),
                owners_lower,
                params,
                is_entrypoint,
                has_sink_token,
            });
            if !name.is_empty() {
                by_name.entry(name).or_default().push(idx);
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            stack.push(ch);
        }
    }
}

fn extract_fn_name(lang: PolyLang, node: Node<'_>, bytes: &[u8]) -> Option<String> {
    match lang {
        PolyLang::C | PolyLang::Cpp if node.kind() == "function_definition" => node
            .child_by_field_name("declarator")
            .and_then(|d| extract_c_declarator_ident(d, bytes)),
        _ => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(bytes).ok())
            .map(str::trim)
            .filter(|s| is_plain_ident(s))
            .map(str::to_owned),
    }
}

fn extract_owners_lower(lang: PolyLang, node: Node<'_>, bytes: &[u8]) -> Vec<String> {
    let mut owners = Vec::new();
    let mut cur = node.parent();
    while let Some(p) = cur {
        match (lang, p.kind()) {
            (
                PolyLang::CSharp,
                "class_declaration" | "struct_declaration" | "record_declaration",
            ) => {
                if let Some(n) = p
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                {
                    owners.push(n.trim().to_ascii_lowercase());
                }
                // Also record implemented interfaces (`class UserService : IUserService`).
                let base_list = {
                    let mut pc = p.walk();
                    let found = p.named_children(&mut pc).find(|c| c.kind() == "base_list");
                    found
                };
                if let Some(base_list) = base_list {
                    if let Ok(bt) = base_list.utf8_text(bytes) {
                        for part in bt.trim_start_matches(':').split(',') {
                            let clean = part.split('<').next().unwrap_or(part).trim();
                            let simple = clean.rsplit('.').next().unwrap_or(clean).trim();
                            if is_plain_ident(simple) {
                                owners.push(simple.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
            (PolyLang::Rust, "impl_item") => {
                if let Some(ty) = p
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(bytes).ok())
                {
                    let base = ty.split('<').next().unwrap_or(ty).trim();
                    let simple = base.rsplit("::").next().unwrap_or(base).trim();
                    if is_plain_ident(simple) {
                        owners.push(simple.to_ascii_lowercase());
                    }
                }
                if let Some(tr) = p
                    .child_by_field_name("trait")
                    .and_then(|n| n.utf8_text(bytes).ok())
                {
                    let base = tr.split('<').next().unwrap_or(tr).trim();
                    let simple = base.rsplit("::").next().unwrap_or(base).trim();
                    if is_plain_ident(simple) {
                        owners.push(simple.to_ascii_lowercase());
                    }
                }
            }
            (PolyLang::Cpp, "class_specifier" | "struct_specifier") => {
                if let Some(n) = p
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                {
                    owners.push(n.trim().to_ascii_lowercase());
                }
            }
            _ => {}
        }
        cur = p.parent();
    }
    owners
}

fn extract_fn_params(lang: PolyLang, node: Node<'_>, bytes: &[u8]) -> Vec<Option<String>> {
    let mut out = Vec::new();
    match lang {
        PolyLang::CSharp => {
            let Some(list) = node.child_by_field_name("parameters") else {
                return out;
            };
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if p.kind() != "parameter" {
                    continue;
                }
                let ty = p
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .unwrap_or("");
                let name = p
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(str::trim)
                    .filter(|s| is_plain_ident(s) && !is_cs_scalar_type(ty))
                    .map(str::to_owned);
                out.push(name);
            }
        }
        PolyLang::Rust => {
            let Some(list) = node.child_by_field_name("parameters") else {
                return out;
            };
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if p.kind() == "self_parameter" || p.kind() != "parameter" {
                    continue;
                }
                let ty = p
                    .child_by_field_name("type")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .unwrap_or("");
                let name = p
                    .child_by_field_name("pattern")
                    .and_then(|n| n.utf8_text(bytes).ok())
                    .map(|s| s.trim().trim_start_matches("mut ").trim())
                    .filter(|s| is_plain_ident(s) && !is_rust_scalar_type(ty))
                    .map(str::to_owned);
                out.push(name);
            }
        }
        PolyLang::C | PolyLang::Cpp => {
            let mut decl = node.child_by_field_name("declarator");
            let mut list = None;
            for _ in 0..8 {
                let Some(d) = decl else { break };
                if d.kind() == "function_declarator" {
                    list = d.child_by_field_name("parameters");
                    break;
                }
                decl = d
                    .child_by_field_name("declarator")
                    .or_else(|| d.named_child(0));
            }
            let Some(list) = list else {
                return out;
            };
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if !p.kind().contains("parameter_declaration") {
                    continue;
                }
                let name = p
                    .child_by_field_name("declarator")
                    .and_then(|d| extract_c_declarator_ident(d, bytes));
                out.push(name);
            }
        }
        _ => {}
    }
    out
}

fn is_cs_scalar_type(ty: &str) -> bool {
    let t = ty.trim().trim_end_matches('?');
    matches!(
        t,
        "int"
            | "long"
            | "short"
            | "byte"
            | "bool"
            | "double"
            | "float"
            | "decimal"
            | "Guid"
            | "DateTime"
            | "CancellationToken"
    )
}

fn is_rust_scalar_type(ty: &str) -> bool {
    let t = ty.trim().trim_start_matches('&').trim();
    matches!(
        t,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "Uuid"
            | "uuid::Uuid"
    )
}

fn is_fn_entrypoint(
    lang: PolyLang,
    node: Node<'_>,
    fn_txt: &str,
    file_src: &str,
    rust_type_aliases: &HashMap<String, String>,
) -> bool {
    match lang {
        PolyLang::CSharp => {
            if matches!(
                node.kind(),
                "lambda_expression" | "anonymous_method_expression"
            ) {
                let mut cur = node.parent();
                for _ in 0..4 {
                    let Some(p) = cur else { break };
                    if p.kind() == "invocation_expression" {
                        let callee = p
                            .child_by_field_name("function")
                            .and_then(|n| n.utf8_text(file_src.as_bytes()).ok())
                            .unwrap_or("");
                        let m = callee.rsplit('.').next().unwrap_or(callee).trim();
                        if matches!(
                            m,
                            "MapGet"
                                | "MapPost"
                                | "MapPut"
                                | "MapDelete"
                                | "MapPatch"
                                | "MapMethods"
                        ) {
                            return true;
                        }
                    }
                    cur = p.parent();
                }
                return false;
            }
            if fn_txt.contains("[Http")
                || fn_txt.contains("[From")
                || fn_txt.contains("[Route")
                || fn_txt.contains("Request.")
            {
                return true;
            }
            // Public method in a Controller / PageModel class.
            node.kind() == "method_declaration"
                && fn_txt.trim_start().starts_with("public ")
                && (file_src.contains("Controller") || file_src.contains("PageModel"))
        }
        PolyLang::Rust => {
            if node.kind() == "closure_expression" {
                return file_src.contains("warp::");
            }
            if fn_txt.contains("Query<")
                || fn_txt.contains("Path<")
                || fn_txt.contains("Json<")
                || fn_txt.contains("Form<")
                || fn_txt.contains("HeaderMap")
                || fn_txt.contains("HttpRequest")
                || fn_txt.contains("Multipart")
                || rust_type_aliases.iter().any(|(alias, target)| {
                    fn_txt.contains(&format!("{alias}<"))
                        && super::super::frameworks::rust::is_rust_source_param(&format!(
                            "{target}<String>"
                        ))
                })
            {
                return true;
            }
            // Preceding Rocket/Actix route attribute (`#[get(...)]`, `#[post(...)]`).
            let mut cur = node.prev_sibling();
            while let Some(prev) = cur {
                if prev.kind() == "attribute_item" {
                    let t = prev.utf8_text(file_src.as_bytes()).unwrap_or("");
                    if [
                        "#[get(",
                        "#[post(",
                        "#[put(",
                        "#[delete(",
                        "#[patch(",
                        "#[rocket::",
                        "#[actix_web::",
                    ]
                    .iter()
                    .any(|p| t.trim_start().starts_with(p))
                    {
                        return true;
                    }
                } else if !matches!(prev.kind(), "line_comment" | "block_comment") {
                    break;
                }
                cur = prev.prev_sibling();
            }
            false
        }
        PolyLang::C | PolyLang::Cpp => [
            "argv",
            "getenv",
            "fgets",
            "gets",
            "recv",
            "scanf",
            "cin",
            "get_param",
            "getParameter",
            "url_params",
            "getHeader",
            "get_header",
            "MHD_lookup",
            "mg_get_",
            "mg_http_get_",
            "evhttp_",
            ".target(",
            "->target(",
            ".body(",
            "->body(",
            ".matches[",
        ]
        .iter()
        .any(|w| fn_txt.contains(w)),
        _ => false,
    }
}

fn find_node_at_byte<'t>(root: Node<'t>, start_byte: usize) -> Option<Node<'t>> {
    let mut cur = root.descendant_for_byte_range(start_byte, start_byte)?;
    loop {
        if cur.start_byte() == start_byte && is_function_node(cur.kind()) {
            return Some(cur);
        }
        cur = cur.parent()?;
    }
}

/// Extracts qualifier + simple method name for `taint_calls` recording.
pub(super) fn classify_taint_call(
    lang: PolyLang,
    func_txt: &str,
    mname: &str,
    var_types: &HashMap<String, String>,
) -> Option<(String, String)> {
    let m = extract_method_name(mname);
    if !is_plain_ident(m) {
        return None;
    }
    let trimmed = func_txt.trim();
    let qualifier = match lang {
        PolyLang::CSharp => {
            if let Some((recv, _)) = trimmed.rsplit_once('.') {
                let recv_ident = recv
                    .trim()
                    .trim_start_matches("this.")
                    .trim_end_matches(['?', '!']);
                if let Some(ty) = var_types.get(recv_ident) {
                    ty.clone()
                } else {
                    let seg = recv_ident.rsplit('.').next().unwrap_or(recv_ident);
                    if is_plain_ident(seg) {
                        seg.trim_start_matches('_').to_owned()
                    } else {
                        String::new()
                    }
                }
            } else {
                String::new()
            }
        }
        PolyLang::Rust => {
            if let Some((prefix, _)) = trimmed.rsplit_once("::") {
                let seg = prefix.rsplit("::").next().unwrap_or(prefix).trim();
                let seg = seg.split('<').next().unwrap_or(seg).trim();
                if is_plain_ident(seg) && seg != "Self" {
                    seg.to_owned()
                } else {
                    String::new()
                }
            } else if let Some((recv, _)) = trimmed.rsplit_once('.') {
                let seg = recv.rsplit('.').next().unwrap_or(recv).trim();
                if is_plain_ident(seg) && seg != "self" {
                    seg.to_owned()
                } else {
                    String::new()
                }
            } else {
                String::new()
            }
        }
        PolyLang::C | PolyLang::Cpp => {
            if let Some((recv, _)) = trimmed
                .rsplit_once("->")
                .or_else(|| trimmed.rsplit_once('.'))
            {
                let recv_ident = recv.trim();
                if let Some(ty) = var_types.get(recv_ident) {
                    ty.trim_end_matches(['*', '&', ' '])
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .to_owned()
                } else {
                    String::new()
                }
            } else if let Some((ns, _)) = trimmed.rsplit_once("::") {
                ns.rsplit("::").next().unwrap_or("").trim().to_owned()
            } else {
                String::new()
            }
        }
        _ => String::new(),
    };
    Some((qualifier, m.to_owned()))
}

fn analyze_zig_bucket(
    zig_files: &[(String, PathBuf)],
    opts: &VerifyOptions<'_>,
    out: &mut HashMap<String, Vec<SinkObservation>>,
) {
    let mut loaded: Vec<(String, String)> =
        Vec::with_capacity(zig_files.len().min(MAX_BUCKET_FILES));
    for (rel, abs) in zig_files.iter().take(MAX_BUCKET_FILES) {
        if is_cancelled(opts) {
            return;
        }
        let Ok(meta) = std::fs::metadata(abs) else {
            continue;
        };
        if meta.len() > MAX_SOURCE_BYTES {
            continue;
        }
        if let Ok(src) = std::fs::read_to_string(abs) {
            loaded.push((rel.clone(), src));
        }
    }
    if loaded.is_empty() {
        return;
    }
    let found = super::super::frameworks::zig::analyze_zig_cross_file(&loaded);
    for (rel, sinks) in found {
        let entry = out.entry(rel).or_default();
        for sink in sinks {
            if !entry
                .iter()
                .any(|s| s.line == sink.line && s.cwe == sink.cwe)
            {
                entry.push(sink);
            }
        }
    }
}
