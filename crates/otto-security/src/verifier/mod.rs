//! Deterministic, zero-AI Stage-2 static verifier for SAST findings.
//!
//! Runs after Opengrep Stage-1 inside `otto-security`:
//! 1. **Fail-safe refutation** of injection/dataflow findings on `.java` files when AST
//!    constant folding, dead-branch pruning, bounded collection/map slot modeling, or 1-hop
//!    helper summaries *deterministically prove* that either the sink line is unreachable or
//!    every sink argument is constant/sanitized. Unmodeled constructs collapse to `Unknown`
//!    and always keep the finding.
//! 2. **Deterministic recall augmentation** for generic JDK/J2EE sinks and patterns missed by
//!    single-file YAML rules (1-hop cross-file request wrappers, `HttpSession.setAttribute`
//!    first-argument trust boundaries, `java.nio.file.Paths.get`/`Files.newInputStream`, and
//!    `.properties`-configured weak `MessageDigest` hashes).

#[cfg(test)]
mod corpus_bench_tests;
pub(crate) mod eval;
pub(crate) mod frameworks;
pub(crate) mod polyglot;
mod polyglot_detectors;
pub(crate) mod python;

pub use frameworks::{framework_catalog_summary, FrameworkCatalogSummary, LanguageCatalogSummary};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use globset::GlobSet;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::incremental::EXTRA_PRUNED_BUILD_DIRS;
use crate::{Check, Finding, FindingRelevance, Severity};

use self::eval::{cwe_to_mask, parse_java, Env, MethodAnalysis, MethodEvaluator, ProjectIndex};
use self::polyglot::PolyLang;

const MAX_SOURCE_BYTES: u64 = 256 * 1024;
/// Stack size for verifier worker threads (8 MiB instead of the 2 MiB default on macOS/Linux)
/// so deeply nested ASTs never risk overflowing worker thread stacks.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
/// Version token included in the Opengrep incremental cache key whenever verifier behavior changes.
pub(crate) const VERIFIER_VERSION: &str = "otto-verifier-10";

/// Injection / dataflow CWEs eligible for Stage-2 deterministic taint refutation.
/// Static crypto/PRNG/cookie configuration findings (CWE-326/327/328/330/614) are never
/// refuted by dataflow argument checks.
const DATAFLOW_CWES: &[&str] = &[
    "CWE-22", "CWE-23", "CWE-36", "CWE-78", "CWE-79", "CWE-80", "CWE-81", "CWE-83", "CWE-89",
    "CWE-90", "CWE-94", "CWE-95", "CWE-113", "CWE-120", "CWE-501", "CWE-502", "CWE-601", "CWE-611",
    "CWE-643", "CWE-918", "CWE-943",
];

type MethodSpanAnalysis = ((u64, u64), MethodAnalysis);
type FileMethodAnalyses = Vec<MethodSpanAnalysis>;

#[derive(Debug, Default, Clone)]
pub struct VerificationStats {
    pub files_verified: usize,
    pub methods_analyzed: usize,
    pub refuted_dead_branch: usize,
    pub refuted_safe_args: usize,
    pub augmented_findings: usize,
    pub wall_ms: u64,
}

/// Options controlling Stage-2 static verification scope, exclusions, and cancellation.
#[derive(Debug, Default, Clone)]
pub struct VerifyOptions<'a> {
    /// Glob exclusion patterns (typically `ScanSettings::effective_excludes_for_root`, which
    /// already includes global excludes, per-root excludes, and `TEST_EXCLUDE_GLOBS` when
    /// `include_tests` is `false`).
    pub excludes: &'a [String],
    /// When `Some`, restrict augmentation to these root-relative file paths (for incremental
    /// partial scans) so partial and full scans emit identical findings for the same file.
    pub selected_files: Option<&'a [String]>,
    /// Whether to emit deterministic standard-library augmentation findings in addition to
    /// refuting provable Stage-1 false positives.
    pub augment: bool,
    /// Optional scan cancellation token checked during traversal and parallel file analysis.
    pub cancel: Option<&'a CancellationToken>,
}

/// Runs the deterministic Stage-2 static verifier over `findings` for `root` across all
/// supported IDE languages (Java, Python, Go, JS/TS/TSX/Angular, Svelte, Rust, C#, C, C++, Zig).
///
/// - Refutes Stage-1 dataflow false positives that are provably unreachable or carry
///   provably safe/constant/sanitized arguments.
/// - Augments missing generic standard-library findings when `augment` is true.
pub fn verify_sast_findings(
    root: &Path,
    findings: &mut Vec<Finding>,
    augment: bool,
) -> VerificationStats {
    verify_sast_findings_with_options(
        root,
        findings,
        &VerifyOptions {
            augment,
            ..VerifyOptions::default()
        },
    )
}

/// Runs the deterministic Stage-2 static verifier with explicit scan exclusions, incremental
/// file selection, and cancellation support.
pub fn verify_sast_findings_with_options(
    root: &Path,
    findings: &mut Vec<Finding>,
    opts: &VerifyOptions<'_>,
) -> VerificationStats {
    let started = std::time::Instant::now();
    let mut stats = VerificationStats::default();
    if is_cancelled(opts.cancel) {
        stats.wall_ms = started.elapsed().as_millis() as u64;
        return stats;
    }

    let exclude_set = crate::incremental::exclude_globs_for_patterns(opts.excludes).ok();

    // Collect supported files once when augmenting, honoring `.gitignore`, user excludes,
    // `include_tests`, and incremental `selected_files`.
    let all_supported_files = if opts.augment {
        collect_target_files(root, opts.selected_files, exclude_set.as_ref(), opts.cancel)
    } else {
        Vec::new()
    };
    if is_cancelled(opts.cancel) {
        stats.wall_ms = started.elapsed().as_millis() as u64;
        return stats;
    }

    let has_java = findings.iter().any(|f| f.path.ends_with(".java"))
        || all_supported_files
            .iter()
            .any(|(rel, _)| rel.ends_with(".java"));
    let project = if has_java {
        build_project_index(root, exclude_set.as_ref(), opts.cancel)
    } else {
        ProjectIndex::new(HashMap::new(), HashMap::new())
    };
    if is_cancelled(opts.cancel) {
        stats.wall_ms = started.elapsed().as_millis() as u64;
        return stats;
    }

    // Cache analyzed methods per relative file path so Part A and Part B never parse twice.
    let mut file_analyses: HashMap<String, FileMethodAnalyses> = HashMap::new();

    // Part A: Collect unique supported files that have at least one eligible Stage-1 finding
    // plus their flagged line numbers, and analyze them in parallel across CPU cores.
    let mut flagged_lines_by_file: HashMap<String, HashSet<u64>> = HashMap::new();
    for f in findings.iter().filter(|f| is_refutable_finding(f)) {
        let entry = flagged_lines_by_file.entry(f.path.clone()).or_default();
        if let Some(line) = f.line {
            entry.insert(line);
        }
    }
    let mut flagged_files: Vec<String> = flagged_lines_by_file.keys().cloned().collect();
    flagged_files.sort();

    let lines_filter = if opts.augment {
        None
    } else {
        Some(&flagged_lines_by_file)
    };
    let part_a_results = analyze_files_parallel(
        root,
        &flagged_files,
        &project,
        false,
        lines_filter,
        opts.cancel,
    );
    if is_cancelled(opts.cancel) {
        stats.wall_ms = started.elapsed().as_millis() as u64;
        return stats;
    }
    for (rel_path, methods) in part_a_results {
        stats.files_verified += 1;
        stats.methods_analyzed += methods.len();
        file_analyses.insert(rel_path, methods);
    }

    // Apply fail-safe refutation to eligible Stage-1 findings.
    let mut kept = Vec::with_capacity(findings.len());
    for finding in findings.drain(..) {
        if !is_refutable_finding(&finding) {
            kept.push(finding);
            continue;
        }
        let Some(line) = finding.line else {
            kept.push(finding);
            continue;
        };
        let Some(methods) = file_analyses.get(&finding.path) else {
            kept.push(finding);
            continue;
        };
        let Some((_, analysis)) = methods
            .iter()
            .filter(|((start, end), _)| line >= *start && line <= *end)
            .min_by_key(|((start, end), _)| end.saturating_sub(*start))
        else {
            kept.push(finding);
            continue;
        };
        if analysis.incomplete {
            kept.push(finding);
            continue;
        }
        // Check 1: Is the finding line inside an explicitly pruned constant dead branch?
        let in_pruned_branch = analysis
            .pruned_ranges
            .iter()
            .any(|&(s, e)| line >= s && line <= e);
        if in_pruned_branch && !analysis.reachable_lines.contains(&line) {
            stats.refuted_dead_branch += 1;
            continue;
        }
        let finding_mask = finding
            .cwe_ids
            .iter()
            .fold(0u16, |acc, c| acc | cwe_to_mask(c));
        // Check 2: If a sink observation in our interpreter ALSO flagged this line + CWE, keep it!
        let confirmed_by_sink = analysis
            .detected_sinks
            .iter()
            .any(|s| s.line == line && finding.cwe_ids.iter().any(|c| c == s.cwe));
        if confirmed_by_sink {
            kept.push(finding);
            continue;
        }
        // Check 3: Refute ONLY when one or more modeled sinks for this finding's exact line and
        // CWE mask were evaluated AND every evaluated argument across all matching sinks on this
        // line is provably safe. Never fall back to nearby lines or arbitrary call arguments.
        if all_sink_args_on_line_safe(analysis, line, finding_mask) {
            stats.refuted_safe_args += 1;
            continue;
        }
        kept.push(finding);
    }
    *findings = kept;

    // Part B: Deterministic recall augmentation on supported source files in `root` (parallelized).
    if opts.augment && !is_cancelled(opts.cancel) {
        let unanalyzed: Vec<String> = all_supported_files
            .iter()
            .filter(|(rel, _)| !file_analyses.contains_key(rel))
            .map(|(rel, _)| rel.clone())
            .collect();
        let part_b_results =
            analyze_files_parallel(root, &unanalyzed, &project, true, None, opts.cancel);
        if is_cancelled(opts.cancel) {
            stats.wall_ms = started.elapsed().as_millis() as u64;
            return stats;
        }
        for (rel_path, methods) in part_b_results {
            stats.files_verified += 1;
            stats.methods_analyzed += methods.len();
            file_analyses.insert(rel_path, methods);
        }
        let root_str = root.to_string_lossy().into_owned();
        // Pre-index existing non-LowConfidence findings by `(path, cwe)` so
        // Stage-2 sink deduplication is O(F + S) instead of O(S * F).
        let mut existing_by_path_cwe: HashMap<(String, String), Vec<(bool, u64)>> =
            HashMap::with_capacity(findings.len());
        for existing in findings.iter() {
            if existing.relevance == Some(FindingRelevance::LowConfidence) {
                continue;
            }
            let Some(l) = existing.line else {
                continue;
            };
            let is_verifier = existing.engine == "otto-verifier";
            for cwe in &existing.cwe_ids {
                existing_by_path_cwe
                    .entry((existing.path.clone(), cwe.clone()))
                    .or_default()
                    .push((is_verifier, l));
            }
        }
        for (rel_path, _) in all_supported_files {
            let Some(methods) = file_analyses.get(&rel_path) else {
                continue;
            };
            for ((m_start, m_end), analysis) in methods {
                for sink in &analysis.detected_sinks {
                    // Deduplicate against existing Stage-1 findings in the same enclosing method
                    // + CWE, and against existing `otto-verifier` findings on the exact same line
                    // + CWE so two distinct sinks on different lines (e.g. Svelte `{@html}` and
                    // `<iframe srcdoc={...}>`) never swallow each other.
                    let key = (rel_path.clone(), sink.cwe.to_string());
                    let already_present = existing_by_path_cwe.get(&key).is_some_and(|entries| {
                        entries.iter().any(|&(is_verifier, l)| {
                            if is_verifier {
                                l == sink.line
                            } else {
                                l >= *m_start && l <= *m_end
                            }
                        })
                    });
                    if already_present {
                        continue;
                    }
                    existing_by_path_cwe
                        .entry(key)
                        .or_default()
                        .push((true, sink.line));
                    let identity = format!(
                        "otto-verifier\0{root_str}\0{rel_path}\0{}\0{}",
                        sink.rule_id, sink.line
                    );
                    let mut cwe_ids = vec![sink.cwe.to_owned()];
                    if (sink.rule_id.contains("template-injection")
                        || sink.rule_id.contains("ssti"))
                        && !cwe_ids.iter().any(|c| c == "CWE-1336")
                    {
                        cwe_ids.push("CWE-1336".into());
                    } else if sink.rule_id.contains("unsafe-transmute")
                        && !cwe_ids.iter().any(|c| c == "CWE-787")
                    {
                        cwe_ids.push("CWE-787".into());
                    }
                    findings.push(Finding {
                        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                        engine: "otto-verifier".into(),
                        check: Check::Sast,
                        severity: severity_for_cwe(sink.cwe),
                        root: root_str.clone(),
                        path: rel_path.clone(),
                        line: Some(sink.line),
                        end_line: Some(sink.line),
                        sarif_source: None,
                        rule: sink.rule_id.into(),
                        title: sink.message.into(),
                        description: sink.message.into(),
                        fix: fix_for_cwe(sink.cwe).into(),
                        cve_ids: Vec::new(),
                        cwe_ids,
                        package_name: None,
                        installed_version: None,
                        fixed_version: None,
                        references: Vec::new(),
                        original_severity: None,
                        relevance: None,
                        mitigation_reason: None,
                        reachability: None,
                        suppressions: Vec::new(),
                    });
                    stats.augmented_findings += 1;
                }
            }
        }
    }

    stats.wall_ms = started.elapsed().as_millis() as u64;
    stats
}

fn is_supported_source_path(path: &str) -> bool {
    path.ends_with(".java") || path.ends_with(".py") || PolyLang::from_path(path).is_some()
}

fn is_refutable_finding(f: &Finding) -> bool {
    f.check == Check::Sast
        && f.engine == "opengrep"
        && f.relevance != Some(FindingRelevance::LowConfidence)
        && is_supported_source_path(&f.path)
        && f.cwe_ids
            .iter()
            .any(|cwe| DATAFLOW_CWES.contains(&cwe.as_str()))
}

fn severity_for_cwe(cwe: &str) -> Severity {
    match cwe {
        "CWE-78" | "CWE-89" | "CWE-94" | "CWE-95" | "CWE-119" | "CWE-120" | "CWE-295"
        | "CWE-347" | "CWE-502" | "CWE-611" | "CWE-22" | "CWE-787" | "CWE-918" | "CWE-943"
        | "CWE-1321" | "CWE-1336" => Severity::High,
        _ => Severity::Medium,
    }
}

fn fix_for_cwe(cwe: &str) -> &'static str {
    match cwe {
        "CWE-328" | "CWE-327" => "Use SHA-256 or stronger cryptographic primitives (or pass usedforsecurity=False for non-security checksums).",
        "CWE-22" => "Canonicalize the resolved path and verify it stays within an explicit base directory before filesystem access.",
        "CWE-89" | "CWE-943" => "Use parameterized queries or structured query builders instead of concatenating untrusted input.",
        "CWE-78" => "Avoid invoking a shell with untrusted input; pass arguments directly as an array and validate against an allowlist.",
        "CWE-79" => "Encode or sanitize untrusted data for the target HTML/DOM context before rendering.",
        "CWE-119" | "CWE-787" => "Avoid unsafe std::mem::transmute and unchecked raw pointer operations on untrusted input; use safe checked conversions with explicit length validation.",
        "CWE-295" => "Enable TLS certificate and hostname verification instead of disabling certificate checks.",
        "CWE-347" => "Verify JWT signatures with jwt.verify() using an explicit algorithm allowlist (never 'none') and load signing keys from a secret manager.",
        "CWE-502" => "Use a safe loader (e.g. yaml.safe_load) and avoid deserializing untrusted input.",
        "CWE-601" => "Validate redirect targets against an explicit allowlist of trusted origins or relative paths before redirecting.",
        "CWE-918" => "Validate outbound URLs against an explicit host/scheme allowlist and block private/loopback/metadata IP ranges.",
        "CWE-1321" => "Reject '__proto__', 'constructor', and 'prototype' keys (or use Object.create(null) / Map) before dynamic property assignment or deep merging.",
        "CWE-1333" => "Avoid passing untrusted input to new RegExp() without escaping and eliminate nested quantifiers that cause catastrophic backtracking.",
        "CWE-1336" => "Render static template files and pass user data as auto-escaped context variables instead of compiling untrusted input as a template.",
        _ => "Validate, sanitize, or parameterize untrusted input before passing it to sensitive APIs.",
    }
}

/// Returns true ONLY when at least one modeled sink on `line` matches `cwe_mask` AND every
/// recorded argument across ALL matching sinks on `line` is provably safe for `cwe_mask`.
fn all_sink_args_on_line_safe(analysis: &MethodAnalysis, line: u64, cwe_mask: u16) -> bool {
    if cwe_mask == 0 {
        return false;
    }
    let mut saw_any = false;
    for (&(sl, sm), args) in &analysis.line_sink_args {
        if sl == line && (sm & cwe_mask) != 0 {
            if args.is_empty() {
                return false;
            }
            saw_any = true;
            if !args.iter().all(|v| v.is_provably_safe_for(cwe_mask)) {
                return false;
            }
        }
    }
    saw_any
}

fn might_contain_target_sink(src: &str) -> bool {
    if frameworks::java::might_contain_framework_sink(src) {
        return true;
    }
    let has_sink = src.contains("MessageDigest")
        || src.contains("setAttribute")
        || src.contains("putValue")
        || src.contains("Paths.get")
        || src.contains("Path.of")
        || src.contains("Files.")
        || src.contains("DocumentBuilderFactory")
        || src.contains("SAXParserFactory")
        || src.contains("XMLInputFactory")
        || src.contains("getWriter")
        || src.contains("sendError")
        || src.contains("sendRedirect")
        || src.contains("addHeader")
        || src.contains("setHeader")
        || src.contains("addCookie")
        || src.contains("Runtime.getRuntime")
        || src.contains("ProcessBuilder")
        || src.contains("DirContext")
        || src.contains(".search(")
        || src.contains("XPath")
        || src.contains("executeQuery")
        || src.contains("executeUpdate")
        || src.contains("prepareCall")
        || src.contains("addBatch");
    if !has_sink {
        return false;
    }
    // `MessageDigest` weak-hash checks only need a `Properties` or literal algorithm;
    // all other augmented sinks require a taint source (Servlet request, Cookie, env, reader,
    // socket, URLConnection, Properties, ResultSet, or System.getProperty) inside the file.
    src.contains("MessageDigest")
        || src.contains("ServletRequest")
        || src.contains("Request")
        || src.contains("request")
        || src.contains("Cookie")
        || src.contains("getenv")
        || src.contains("getProperty")
        || src.contains("BufferedReader")
        || src.contains("getInputStream")
        || src.contains("ResultSet")
        || src.contains("Console")
        || src.contains("Scanner")
        || src.contains("getParameter")
        || src.contains("getHeader")
        || src.contains("getQueryString")
}

fn is_cancelled(cancel: Option<&CancellationToken>) -> bool {
    cancel.is_some_and(CancellationToken::is_cancelled)
}

fn analyze_chunk(
    root: &Path,
    chunk: &[String],
    project: &ProjectIndex,
    prefilter: bool,
    flagged_lines: Option<&HashMap<String, HashSet<u64>>>,
    cancel: Option<&CancellationToken>,
) -> Vec<(String, FileMethodAnalyses)> {
    let mut local = Vec::new();
    for rel in chunk {
        if is_cancelled(cancel) {
            break;
        }
        let abs = root.join(rel);
        let Ok(meta) = std::fs::metadata(&abs) else {
            continue;
        };
        if meta.len() > MAX_SOURCE_BYTES {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(&abs) else {
            continue;
        };
        let only_lines = flagged_lines.and_then(|m| m.get(rel));
        let methods_opt = if rel.ends_with(".java") {
            if prefilter && !might_contain_target_sink(&src) {
                None
            } else {
                analyze_java_source(&src, project, only_lines, prefilter)
            }
        } else if rel.ends_with(".py") {
            if prefilter && !python::might_contain_py_sink(&src) {
                None
            } else {
                python::analyze_python_source(&src, root, only_lines, prefilter)
            }
        } else if let Some(lang) = PolyLang::from_path(rel) {
            if prefilter && !lang.might_contain_sink(&src) {
                None
            } else {
                polyglot::analyze_poly_source(lang, &src, only_lines, prefilter)
            }
        } else {
            None
        };
        if let Some(methods) = methods_opt {
            local.push((rel.clone(), methods));
        }
    }
    local
}

fn analyze_files_parallel(
    root: &Path,
    rel_paths: &[String],
    project: &ProjectIndex,
    prefilter: bool,
    flagged_lines: Option<&HashMap<String, HashSet<u64>>>,
    cancel: Option<&CancellationToken>,
) -> Vec<(String, FileMethodAnalyses)> {
    if rel_paths.is_empty() || is_cancelled(cancel) {
        return Vec::new();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(rel_paths.len());
    let chunk_size = rel_paths.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (idx, chunk) in rel_paths.chunks(chunk_size).enumerate() {
            match std::thread::Builder::new()
                .name(format!("otto-sec-verify-{idx}"))
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    analyze_chunk(root, chunk, project, prefilter, flagged_lines, cancel)
                }) {
                Ok(handle) => handles.push((idx, chunk.len(), handle)),
                Err(err) => {
                    // Fail safe: skip this chunk rather than running AST recursion on tokio's
                    // smaller blocking-thread stack (2 MiB default), keeping all Stage-1 findings.
                    tracing::warn!(
                        error = %err,
                        chunk_idx = idx,
                        chunk_len = chunk.len(),
                        "verifier worker spawn failed; skipping chunk to preserve stack safety"
                    );
                }
            }
        }
        let mut all = Vec::new();
        for (idx, chunk_len, handle) in handles {
            match handle.join() {
                Ok(mut part) => all.append(&mut part),
                Err(_) => {
                    tracing::warn!(
                        chunk_idx = idx,
                        chunk_len,
                        "verifier worker thread panicked; keeping Stage-1 findings for chunk"
                    );
                }
            }
        }
        all
    })
}

fn analyze_java_source(
    source: &str,
    project: &ProjectIndex,
    only_lines: Option<&HashSet<u64>>,
    prefilter_methods: bool,
) -> Option<FileMethodAnalyses> {
    let tree = parse_java(source)?;
    let mut results = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if matches!(
            node.kind(),
            "method_declaration" | "constructor_declaration"
        ) {
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let should_analyze = match only_lines {
                Some(lines) => lines.iter().any(|&l| l >= start && l <= end),
                None if prefilter_methods => node
                    .utf8_text(source.as_bytes())
                    .is_ok_and(might_contain_target_sink),
                None => true,
            };
            if should_analyze {
                let evaluator = MethodEvaluator::new(source, &tree, project, 0);
                let (analysis, _, _) = evaluator.analyze_method(node, Env::default());
                results.push(((start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    Some(results)
}

fn build_project_index(
    root: &Path,
    exclude_set: Option<&GlobSet>,
    cancel: Option<&CancellationToken>,
) -> ProjectIndex {
    let mut classes: HashMap<String, PathBuf> = HashMap::new();
    let mut ambiguous_classes: HashSet<String> = HashSet::new();
    let mut properties = HashMap::new();
    // Walk with Opengrep's exclusions (`--no-git-ignore` + `BASE_EXCLUDED_DIRS` only) so
    // duplicate class names in gitignored or vendored/build folders remain visible to the
    // ambiguity guard and cannot silently resolve to an unrelated class in another package.
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .standard_filters(false)
        .follow_links(false)
        .filter_entry(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !BASE_EXCLUDED_DIRS.contains(&name))
        });

    for entry in builder.build().flatten() {
        if is_cancelled(cancel) {
            break;
        }
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        if let (Some(excludes), Ok(rel)) = (exclude_set, path.strip_prefix(root)) {
            if excludes.is_match(rel) {
                continue;
            }
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some("java") => {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    if !ambiguous_classes.contains(stem) {
                        if classes.contains_key(stem) {
                            // Duplicate simple class name across packages -> mark ambiguous so
                            // cross-file resolution safely returns Unknown.
                            classes.remove(stem);
                            ambiguous_classes.insert(stem.to_owned());
                        } else {
                            classes.insert(stem.to_owned(), path.to_path_buf());
                        }
                    }
                }
            }
            Some("properties") => {
                if let Ok(meta) = entry.metadata() {
                    if meta.len() <= MAX_SOURCE_BYTES {
                        if let Ok(content) = std::fs::read_to_string(path) {
                            parse_properties_file(&content, &mut properties);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ProjectIndex::new(classes, properties)
}

fn collect_target_files(
    root: &Path,
    selected_files: Option<&[String]>,
    exclude_set: Option<&GlobSet>,
    cancel: Option<&CancellationToken>,
) -> Vec<(String, PathBuf)> {
    if let Some(selected) = selected_files {
        let mut files = Vec::new();
        for raw in selected {
            if is_cancelled(cancel) {
                break;
            }
            let rel_str = raw.trim_start_matches('/').replace('\\', "/");
            if !is_supported_source_path(&rel_str) {
                continue;
            }
            let rel_path = Path::new(&rel_str);
            if rel_path.components().any(|c| {
                c.as_os_str().to_str().is_some_and(|name| {
                    BASE_EXCLUDED_DIRS.contains(&name) || EXTRA_PRUNED_BUILD_DIRS.contains(&name)
                })
            }) {
                continue;
            }
            if exclude_set.is_some_and(|set| set.is_match(rel_path)) {
                continue;
            }
            let abs = root.join(rel_path);
            if abs.is_file() {
                files.push((rel_str, abs));
            }
        }
        return files;
    }

    let mut files = Vec::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(true)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|entry| {
            entry.file_name().to_str().is_none_or(|name| {
                !BASE_EXCLUDED_DIRS.contains(&name) && !EXTRA_PRUNED_BUILD_DIRS.contains(&name)
            })
        });
    for entry in builder.build().flatten() {
        if is_cancelled(cancel) {
            break;
        }
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        if let Ok(rel) = path.strip_prefix(root) {
            if exclude_set.is_some_and(|set| set.is_match(rel)) {
                continue;
            }
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if is_supported_source_path(&rel_str) {
                files.push((rel_str, path.to_path_buf()));
            }
        }
    }
    files
}

fn parse_properties_file(content: &str, out: &mut HashMap<String, String>) {
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let split = line.find('=').or_else(|| line.find(':'));
        if let Some(idx) = split {
            let key = line[..idx].trim();
            let val = line[idx + 1..].trim();
            if !key.is_empty() && !val.is_empty() {
                out.insert(key.to_owned(), val.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_finding(root: &Path, rel: &str, line: u64, cwe: &str) -> Finding {
        Finding {
            fingerprint: format!("fp-{rel}-{line}-{cwe}"),
            engine: "opengrep".into(),
            check: Check::Sast,
            severity: Severity::High,
            root: root.to_string_lossy().into_owned(),
            path: rel.into(),
            line: Some(line),
            end_line: Some(line),
            sarif_source: None,
            rule: "test.rule".into(),
            title: "test".into(),
            description: "test".into(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: vec![cwe.into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn refutes_constant_switch_dead_branch_and_keeps_live_branch() {
        let dir = tempfile::tempdir().unwrap();
        let safe_code = r#"
import javax.servlet.http.*;
import java.sql.*;
public class SafeSwitch {
    public void handle(HttpServletRequest req, Statement st) throws Exception {
        String param = req.getParameter("id");
        String bar = "safe";
        char target = "ABC".charAt(1);
        switch (target) {
            case 'A': bar = param; break;
            case 'B': bar = "bob"; break;
            default: bar = "default"; break;
        }
        st.execute("SELECT * FROM users WHERE name='" + bar + "'");
    }
}
"#;
        let vuln_code = r#"
import javax.servlet.http.*;
import java.sql.*;
public class VulnSwitch {
    public void handle(HttpServletRequest req, Statement st) throws Exception {
        String param = req.getParameter("id");
        String bar = "safe";
        char target = "ABC".charAt(0);
        switch (target) {
            case 'A': bar = param; break;
            case 'B': bar = "bob"; break;
        }
        st.execute("SELECT * FROM users WHERE name='" + bar + "'");
    }
}
"#;
        std::fs::write(dir.path().join("SafeSwitch.java"), safe_code).unwrap();
        std::fs::write(dir.path().join("VulnSwitch.java"), vuln_code).unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "SafeSwitch.java", 14, "CWE-89"),
            dummy_finding(dir.path(), "VulnSwitch.java", 13, "CWE-89"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, false);
        assert_eq!(stats.refuted_safe_args, 1);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "VulnSwitch.java");
    }

    #[test]
    fn refutes_safe_list_slot_after_remove_and_keeps_tainted_slot() {
        let dir = tempfile::tempdir().unwrap();
        let safe_code = r#"
import javax.servlet.http.*;
import java.util.*;
import java.sql.*;
public class SafeList {
    public void handle(HttpServletRequest req, Statement st) throws Exception {
        String param = req.getParameter("id");
        List<String> list = new ArrayList<>();
        list.add("safe");
        list.add(param);
        list.add("moresafe");
        list.remove(0);
        String bar = list.get(1);
        st.execute("SELECT * FROM t WHERE x='" + bar + "'");
    }
}
"#;
        let vuln_code = r#"
import javax.servlet.http.*;
import java.util.*;
import java.sql.*;
public class VulnList {
    public void handle(HttpServletRequest req, Statement st) throws Exception {
        String param = req.getParameter("id");
        List<String> list = new ArrayList<>();
        list.add("safe");
        list.add(param);
        list.add("moresafe");
        list.remove(0);
        String bar = list.get(0);
        st.execute("SELECT * FROM t WHERE x='" + bar + "'");
    }
}
"#;
        std::fs::write(dir.path().join("SafeList.java"), safe_code).unwrap();
        std::fs::write(dir.path().join("VulnList.java"), vuln_code).unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "SafeList.java", 14, "CWE-89"),
            dummy_finding(dir.path(), "VulnList.java", 14, "CWE-89"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, false);
        assert_eq!(stats.refuted_safe_args, 1);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].path, "VulnList.java");
    }

    #[test]
    fn resolves_one_hop_cross_file_helper_and_properties_weak_hash() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("RequestWrapper.java"),
            r#"
import javax.servlet.http.*;
public class RequestWrapper {
    private HttpServletRequest request;
    public RequestWrapper(HttpServletRequest req) { this.request = req; }
    public String safeValue() { return "constant"; }
    public String readParam(String k) { return request.getParameter(k); }
}
"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("config.properties"), "alg.hash=MD5\n").unwrap();
        std::fs::write(
            dir.path().join("Handler.java"),
            r#"
import javax.servlet.http.*;
import java.security.*;
import java.util.*;
public class Handler {
    public void safe(HttpServletRequest req) {
        RequestWrapper w = new RequestWrapper(req);
        String x = w.safeValue();
        req.getSession().setAttribute(x, "1");
    }
    public void vuln(HttpServletRequest req) throws Exception {
        RequestWrapper w = new RequestWrapper(req);
        String x = w.readParam("u");
        req.getSession().setAttribute(x, "1");
        Properties props = new Properties();
        String alg = props.getProperty("alg.hash", "SHA512");
        MessageDigest.getInstance(alg);
    }
}
"#,
        )
        .unwrap();

        let mut findings = vec![dummy_finding(dir.path(), "Handler.java", 9, "CWE-501")];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert_eq!(stats.refuted_safe_args, 1);
        assert!(findings
            .iter()
            .any(|f| f.cwe_ids.contains(&"CWE-501".into()) && f.line == Some(14)));
        assert!(findings
            .iter()
            .any(|f| f.cwe_ids.contains(&"CWE-328".into()) && f.line == Some(17)));
    }

    #[test]
    fn utf8_header_and_method_signature_findings_never_panic_or_falsely_refute() {
        let dir = tempfile::tempdir().unwrap();
        let pad = "a".repeat(2046);
        let src = format!(
            "// {pad}相\npublic class Utf8Case {{\n    public void handle(String data, javax.servlet.http.HttpServletResponse resp) throws Exception {{\n        resp.sendRedirect(data);\n    }}\n}}\n"
        );
        std::fs::write(dir.path().join("Utf8Case.java"), src).unwrap();
        // Finding reported on the method signature line (line 3), not inside any pruned branch.
        let mut findings = vec![dummy_finding(dir.path(), "Utf8Case.java", 3, "CWE-601")];
        let stats = verify_sast_findings(dir.path(), &mut findings, false);
        assert_eq!(stats.refuted_dead_branch, 0);
        assert_eq!(findings.len(), 1);
    }

    #[test]
    fn refutes_canonical_path_guard_and_url_encoded_crlf_and_catches_unvalidated_sinks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("GuardCase.java"),
            r#"
import java.io.*;
import java.net.URLEncoder;
import javax.servlet.http.*;
public class GuardCase {
    public void guardedPath(String name) throws Exception {
        File baseDir = new File("/srv/data");
        File f = new File(baseDir, name);
        if (!f.toPath().normalize().toAbsolutePath().startsWith(baseDir.toPath().normalize())) {
            return;
        }
        new FileInputStream(f);
    }
    public void safeHeader(HttpServletRequest req, HttpServletResponse resp) throws Exception {
        String v = URLEncoder.encode(req.getParameter("x"), "UTF-8");
        resp.addHeader("X-Test", v);
    }
    public void unsafeHeader(HttpServletRequest req, HttpServletResponse resp) throws Exception {
        String v = req.getParameter("x");
        resp.addHeader("X-Test", v);
    }
}
"#,
        )
        .unwrap();
        let mut findings = vec![
            dummy_finding(dir.path(), "GuardCase.java", 12, "CWE-22"),
            dummy_finding(dir.path(), "GuardCase.java", 16, "CWE-113"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert_eq!(stats.refuted_safe_args, 2);
        assert!(findings
            .iter()
            .any(|f| f.cwe_ids.contains(&"CWE-113".into()) && f.line == Some(20)));
        assert!(!findings
            .iter()
            .any(|f| f.line == Some(12) || f.line == Some(16)));
    }

    #[test]
    fn polyglot_verifier_covers_python_go_js_svelte_rust_csharp_c_and_zig() {
        let dir = tempfile::tempdir().unwrap();
        // Python: constant ternary safe vs tainted open (separate functions)
        std::fs::write(
            dir.path().join("app.py"),
            r#"
def safe_handler():
    param = request.args.get("f")
    safe = "fixed.txt" if 7 * 18 > 100 else param
    open(safe, "r")

def vuln_handler():
    param = request.args.get("f")
    open(param, "r")
"#,
        )
        .unwrap();
        // Go: canonicalized path guard safe vs tainted exec.Command
        std::fs::write(
            dir.path().join("main.go"),
            r#"package main
import ("net/http"; "os/exec"; "os"; "path/filepath"; "strings")
func handle(w http.ResponseWriter, r *http.Request) {
    u := r.FormValue("u")
    exec.Command("sh", "-c", u)
    p := r.FormValue("p")
    clean := filepath.Clean(filepath.Join("/srv/data", p))
    if !strings.HasPrefix(clean, "/srv/data/") {
        return
    }
    os.ReadFile(clean)
}
"#,
        )
        .unwrap();
        // JavaScript: DOMPurify safe vs innerHTML XSS (separate functions)
        std::fs::write(
            dir.path().join("view.js"),
            r#"
function renderSafe(req) {
    const raw = req.query.name;
    const clean = DOMPurify.sanitize(raw);
    el.innerHTML = clean;
}
function renderVuln(req) {
    const raw = req.query.name;
    el.innerHTML = raw;
}
"#,
        )
        .unwrap();
        // Svelte: {@html} unsanitized vs DOMPurify
        std::fs::write(
            dir.path().join("Card.svelte"),
            r#"<script>
  export let userHtml;
  const safe = DOMPurify.sanitize(userHtml);
</script>
<div>{@html safe}</div>
<div>{@html userHtml}</div>
"#,
        )
        .unwrap();
        // Rust: tainted Command::new from web Query extractor
        std::fs::write(
            dir.path().join("cmd.rs"),
            r#"
fn run(params: Query<Params>) {
    std::process::Command::new(params.bin);
}
"#,
        )
        .unwrap();
        // C#: tainted SqlCommand
        std::fs::write(
            dir.path().join("Repo.cs"),
            r#"
class Repo {
    void Load() {
        var id = Request.Query["id"];
        new SqlCommand("SELECT * FROM t WHERE id=" + id);
    }
}
"#,
        )
        .unwrap();
        // C: tainted gets() -> system()
        std::fs::write(
            dir.path().join("tool.c"),
            r#"
#include <stdio.h>
#include <stdlib.h>
int main(void) {
    char *cmd = gets(buf);
    system(cmd);
    return 0;
}
"#,
        )
        .unwrap();
        // Zig: @setRuntimeSafety(false) + Md5 + dead branch
        std::fs::write(
            dir.path().join("fast.zig"),
            r#"
const std = @import("std");
pub fn run() void {
    @setRuntimeSafety(false);
    if (false) {
        _ = std.c.system("nope");
    }
    _ = std.crypto.hash.Md5;
}
"#,
        )
        .unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "app.py", 5, "CWE-22"),
            dummy_finding(dir.path(), "main.go", 11, "CWE-22"),
            dummy_finding(dir.path(), "view.js", 5, "CWE-79"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        // All 3 safe findings refuted across Python, Go, JS!
        assert_eq!(stats.refuted_safe_args, 3);
        // Tainted / unsafe findings detected across ALL 8 languages!
        assert!(findings.iter().any(|f| f.path == "app.py"
            && f.line == Some(9)
            && f.cwe_ids.contains(&"CWE-22".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "main.go" && f.cwe_ids.contains(&"CWE-78".into())));
        assert!(findings.iter().any(|f| f.path == "view.js"
            && f.line == Some(9)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(findings.iter().any(|f| f.path == "Card.svelte"
            && f.line == Some(6)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "cmd.rs" && f.cwe_ids.contains(&"CWE-78".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "Repo.cs" && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "tool.c" && f.cwe_ids.contains(&"CWE-78".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-120".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-328".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-78".into())));
    }

    #[test]
    fn rejects_unsound_path_regex_and_contains_guards_and_accepts_canonicalized_path_guard() {
        let dir = tempfile::tempdir().unwrap();
        let java_code = r#"
import javax.servlet.http.*;
import java.io.*;
import java.sql.*;
import java.util.*;

public class GuardChecks {
    public void unnormalizedStartsWith(HttpServletRequest req) throws Exception {
        String p = req.getParameter("path");
        if (p.startsWith("/data")) {
            new FileInputStream(p);
        }
    }

    public void permissiveRegex(HttpServletRequest req, Statement st) throws Exception {
        String q = req.getParameter("q");
        if (q.matches(".*")) {
            st.executeQuery("SELECT * FROM users WHERE name='" + q + "'");
        }
    }

    public void blacklistContains(HttpServletRequest req, Statement st, List<String> denied) throws Exception {
        String q = req.getParameter("q");
        if (denied.contains(q)) {
            st.executeQuery("SELECT * FROM users WHERE name='" + q + "'");
        }
    }

    public void dotDotOnlyCheck(HttpServletRequest req) throws Exception {
        String p = req.getParameter("path");
        if (p.contains("..")) {
            return;
        }
        new FileInputStream(p);
    }

    public void singleCharCrlfReplace(HttpServletRequest req, HttpServletResponse resp) {
        String v = req.getParameter("v").replace("\r", "");
        resp.setHeader("X-Test", v);
    }

    public void canonicalizedStartsWith(HttpServletRequest req) throws Exception {
        String p = req.getParameter("path");
        String canon = new File("/data", p).getCanonicalPath();
        if (!canon.startsWith("/data/")) {
            return;
        }
        new FileInputStream(canon);
    }
}
"#;
        std::fs::write(dir.path().join("GuardChecks.java"), java_code).unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "GuardChecks.java", 11, "CWE-22"),
            dummy_finding(dir.path(), "GuardChecks.java", 18, "CWE-89"),
            dummy_finding(dir.path(), "GuardChecks.java", 25, "CWE-89"),
            dummy_finding(dir.path(), "GuardChecks.java", 34, "CWE-22"),
            dummy_finding(dir.path(), "GuardChecks.java", 39, "CWE-113"),
            dummy_finding(dir.path(), "GuardChecks.java", 48, "CWE-22"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, false);

        // Only the canonicalized startsWith guard (line 48) may be refuted!
        assert_eq!(stats.refuted_safe_args, 1);
        let kept_lines: Vec<Option<u64>> = findings.iter().map(|f| f.line).collect();
        assert_eq!(
            kept_lines,
            vec![Some(11), Some(18), Some(25), Some(34), Some(39)]
        );

        // Polyglot (JS + Go): normalizing ONLY the base path while checking raw `p` MUST NOT
        // refute path traversal, whereas normalizing `p` itself before the prefix check DOES refute.
        let js_code = r#"
const fs = require("fs");
const path = require("path");
function badBaseOnly(req) {
    const p = req.query.file;
    if (p.startsWith(path.resolve(ROOT))) {
        return fs.readFileSync(p);
    }
}
function goodNormalizedTarget(req) {
    const safe = path.resolve(ROOT, req.query.file);
    if (!safe.startsWith(path.resolve(ROOT) + path.sep)) {
        return;
    }
    return fs.readFileSync(safe);
}
"#;
        let go_code = r#"
package main
import (
    "net/http"
    "net/url"
    "os"
    "path/filepath"
    "strings"
)
func badBaseOnly(r *http.Request, base string) {
    p := r.URL.Query().Get("file")
    if strings.HasPrefix(p, filepath.Clean(base)) {
        os.Open(p)
    }
}
func badUrlParse(r *http.Request) {
    u, _ := url.Parse(r.URL.Query().Get("next"))
    http.Get(u.String())
}
func goodNormalizedTarget(r *http.Request, base string) {
    p := r.URL.Query().Get("file")
    clean := filepath.Clean(p)
    if !strings.HasPrefix(clean, filepath.Clean(base) + "/") {
        return
    }
    os.Open(clean)
}
"#;
        std::fs::write(dir.path().join("paths.js"), js_code).unwrap();
        std::fs::write(dir.path().join("paths.go"), go_code).unwrap();

        let mut poly_findings = vec![
            dummy_finding(dir.path(), "paths.js", 7, "CWE-22"),
            dummy_finding(dir.path(), "paths.js", 15, "CWE-22"),
            dummy_finding(dir.path(), "paths.go", 13, "CWE-22"),
            dummy_finding(dir.path(), "paths.go", 18, "CWE-918"),
            dummy_finding(dir.path(), "paths.go", 26, "CWE-22"),
        ];
        let poly_stats = verify_sast_findings(dir.path(), &mut poly_findings, false);
        assert_eq!(poly_stats.refuted_safe_args, 2);
        let kept_poly: Vec<(&str, Option<u64>)> = poly_findings
            .iter()
            .map(|f| (f.path.as_str(), f.line))
            .collect();
        assert_eq!(
            kept_poly,
            vec![
                ("paths.js", Some(7)),
                ("paths.go", Some(13)),
                ("paths.go", Some(18))
            ]
        );
    }

    #[test]
    fn respects_gitignore_user_excludes_partial_selection_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let vuln_py = r#"
from flask import request
def handler():
    p = request.args.get("p")
    return open(p).read()
"#;
        std::fs::write(dir.path().join(".gitignore"), "ignored_dir/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("ignored_dir")).unwrap();
        std::fs::create_dir_all(dir.path().join("vendor_custom")).unwrap();
        std::fs::create_dir_all(dir.path().join("tests")).unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("ignored_dir/a.py"), vuln_py).unwrap();
        std::fs::write(dir.path().join("vendor_custom/b.py"), vuln_py).unwrap();
        std::fs::write(dir.path().join("tests/test_c.py"), vuln_py).unwrap();
        std::fs::write(dir.path().join("src/app.py"), vuln_py).unwrap();

        // Excludes include user exclusion + test glob (mirroring include_tests = false).
        let excludes = vec!["vendor_custom/**".to_owned(), "tests/**".to_owned()];

        // Full scan: only src/app.py should be augmented (ignored_dir, vendor_custom, tests skipped).
        let mut full_findings = Vec::new();
        verify_sast_findings_with_options(
            dir.path(),
            &mut full_findings,
            &VerifyOptions {
                excludes: &excludes,
                selected_files: None,
                augment: true,
                cancel: None,
            },
        );
        assert!(!full_findings.is_empty());
        assert!(
            full_findings.iter().all(|f| f.path == "src/app.py"),
            "unexpected findings from excluded/ignored paths: {:?}",
            full_findings.iter().map(|f| &f.path).collect::<Vec<_>>()
        );

        // Partial scan on src/app.py must emit identical findings to full scan!
        let selected = vec!["src/app.py".to_owned()];
        let mut partial_findings = Vec::new();
        verify_sast_findings_with_options(
            dir.path(),
            &mut partial_findings,
            &VerifyOptions {
                excludes: &excludes,
                selected_files: Some(&selected),
                augment: true,
                cancel: None,
            },
        );
        let full_keys: Vec<_> = full_findings
            .iter()
            .map(|f| (&f.path, f.line, &f.rule, &f.cwe_ids))
            .collect();
        let partial_keys: Vec<_> = partial_findings
            .iter()
            .map(|f| (&f.path, f.line, &f.rule, &f.cwe_ids))
            .collect();
        assert_eq!(partial_keys, full_keys);

        // Cancelled token aborts verification without augmenting findings.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut cancelled_findings = Vec::new();
        let stats = verify_sast_findings_with_options(
            dir.path(),
            &mut cancelled_findings,
            &VerifyOptions {
                excludes: &excludes,
                selected_files: None,
                augment: true,
                cancel: Some(&cancel),
            },
        );
        assert!(cancelled_findings.is_empty());
        assert_eq!(stats.files_verified, 0);
    }

    #[test]
    fn adversarial_deep_nesting_never_overflows_stack() {
        let dir = tempfile::tempdir().unwrap();
        // Java: ~40k chained `&&` (~200 KB) + deeply nested parens
        let mut java_and = String::from("class Boom { void f(boolean a, java.sql.Statement st, String q) throws Exception { if (a");
        for _ in 0..40_000 {
            java_and.push_str(" && a");
        }
        java_and.push_str(") { st.executeQuery(q); } } }\n");
        let open_p = "(".repeat(2_000);
        let close_p = ")".repeat(2_000);
        let java_parens =
            format!("class DeepP {{ String f(String x) {{ return {open_p}x{close_p}; }} }}\n");
        // Python: ~40k chained `not` + 1,500 nested calls
        let py_nots = format!(
            "def f(request, x):\n    if {}x:\n        return 1\n",
            "not ".repeat(40_000)
        );
        let py_calls = format!(
            "def g(request, x):\n    return {}x{}\n",
            "h(".repeat(1_500),
            ")".repeat(1_500)
        );
        // JS: ~60k chained `!`
        let js_bangs = format!(
            "function f(x) {{ exec(\"\"); if ({}x) {{}} }}\n",
            "!".repeat(60_000)
        );

        std::fs::write(dir.path().join("Boom.java"), java_and).unwrap();
        std::fs::write(dir.path().join("DeepP.java"), java_parens).unwrap();
        std::fs::write(dir.path().join("nots.py"), py_nots).unwrap();
        std::fs::write(dir.path().join("calls.py"), py_calls).unwrap();
        std::fs::write(dir.path().join("bangs.js"), js_bangs).unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "Boom.java", 1, "CWE-89"),
            dummy_finding(dir.path(), "nots.py", 2, "CWE-89"),
            dummy_finding(dir.path(), "bangs.js", 1, "CWE-78"),
        ];
        // Must complete without stack overflow and fail-safe keep every finding.
        let _ = verify_sast_findings(dir.path(), &mut findings, true);
        assert!(findings.iter().any(|f| f.path == "Boom.java"));
    }

    #[test]
    fn java_soundness_regressions_never_drop_real_vulns_or_emit_cli_fps() {
        let dir = tempfile::tempdir().unwrap();
        let code = r#"
import javax.servlet.http.*;
import java.io.*;
import java.nio.file.*;
import java.sql.*;
import java.text.Normalizer;
import java.util.*;

public class SoundJava {
    public void staticTrim(HttpServletRequest req, Statement st) throws Exception {
        String q = StringUtils.trim(req.getParameter("q"));
        st.executeQuery("SELECT * FROM u WHERE n='" + q + "'");
    }

    public void chainedBuilder(HttpServletRequest req, Statement st) throws Exception {
        StringBuilder sb = new StringBuilder();
        sb.append("SELECT * FROM u WHERE n='").append(req.getParameter("q")).append("'");
        st.executeQuery(sb.toString());
    }

    public void arrayListAndCharBuf(HttpServletRequest req, Statement st) throws Exception {
        List<String> xs = new ArrayList<>(Arrays.asList(req.getParameter("q")));
        for (String x : xs) {
            st.executeQuery("SELECT * FROM u WHERE n='" + x + "'");
        }
        char[] b = new char[64];
        req.getReader().read(b);
        st.executeQuery("SELECT * FROM u WHERE n='" + new String(b) + "'");
    }

    public void nearbyCallAndPathsResolve(HttpServletRequest req, Statement st) throws Exception {
        String sql = "SELECT * FROM u WHERE n='" + req.getParameter("n") + "'";
        log("a");
        log("b");
        log("c");
        st.executeQuery(sql);
        Paths.get("/srv").resolve(req.getParameter("f"));
        Paths.get("/a", "b", req.getParameter("f"));
    }

    public void loopCarriedAndBreak(HttpServletRequest req, Statement st, List<String> params) throws Exception {
        String q = req.getParameter("q");
        for (int i = 0; i < 2; i++) {
            if (i == 1) {
                st.executeQuery("SELECT * FROM u WHERE n='" + q + "'");
            }
        }
        String v = "init";
        for (String p : params) {
            v = p;
            if (check(p)) break;
            v = "ok";
        }
        st.executeQuery("SELECT * FROM u WHERE n='" + v + "'");
    }

    public void fieldAliasAndSwitchAndPathGuard(HttpServletRequest req, Statement st, User u) throws Exception {
        String name = "guest";
        st.executeQuery("SELECT * FROM u WHERE n='" + u.name + "'");
        int mode = 1;
        switch (mode) {
            case MODE_SQL:
                st.executeQuery("SELECT * FROM u WHERE n='" + req.getParameter("q") + "'");
                break;
        }
        String p = req.getParameter("p");
        String norm = Normalizer.normalize(p, Normalizer.Form.NFC);
        if (norm.startsWith("/data/")) {
            new FileInputStream(norm);
        }
        String canon = new File("/data", p).getCanonicalPath();
        if (canon.startsWith("/")) {
            new FileInputStream(canon);
        }
        if (canon.startsWith("/data/")) {
            log("ok");
        }
        new FileInputStream(canon);
    }

    public void safeCliAndHttpClient(HttpClient httpClient, String url) throws Exception {
        Paths.get(System.getenv("APP_HOME"), "conf.yml");
        httpClient.execute(url);
    }
}
"#;
        std::fs::write(dir.path().join("SoundJava.java"), code).unwrap();

        let vuln_lines = [
            (12u64, "CWE-89"),
            (18, "CWE-89"),
            (24, "CWE-89"),
            (28, "CWE-89"),
            (32, "CWE-89"),
            (37, "CWE-22"),
            (38, "CWE-22"),
            (45, "CWE-89"),
            (54, "CWE-89"),
            (59, "CWE-89"),
            (63, "CWE-89"),
            (69, "CWE-22"),
            (73, "CWE-22"),
            (78, "CWE-22"),
        ];
        let mut findings: Vec<Finding> = vuln_lines
            .iter()
            .map(|&(line, cwe)| dummy_finding(dir.path(), "SoundJava.java", line, cwe))
            .collect();
        let stats = verify_sast_findings(dir.path(), &mut findings, true);

        // ZERO of these real vulnerabilities may be refuted!
        assert_eq!(stats.refuted_dead_branch, 0);
        assert_eq!(stats.refuted_safe_args, 0);
        for &(line, _) in &vuln_lines {
            assert!(
                findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.line == Some(line)),
                "real Java vulnerability on line {line} was wrongly refuted!"
            );
        }
        // Safe CLI getenv + httpClient.execute must NOT trigger augmented findings!
        assert!(!findings
            .iter()
            .any(|f| f.line == Some(82) || f.line == Some(83)));
    }

    #[test]
    fn python_soundness_regressions_never_drop_real_vulns_or_emit_common_fps() {
        let dir = tempfile::tempdir().unwrap();
        let code = r#"
import hashlib
import os
from os.path import join
from pathlib import Path
import yaml
from flask import request

def try_except_vuln(cursor):
    uid = request.args.get("id")
    try:
        uid = int(uid)
    except ValueError:
        pass
    cursor.execute("SELECT * FROM u WHERE id=%s" % uid)

def loop_and_containers(cursor, xs):
    first = True
    for p in xs:
        if not first:
            cursor.execute("SELECT " + request.args["c"])
        first = False
    ids = request.args.getlist("id")
    if not ids:
        ids = ["0"]
    cursor.execute("SELECT * FROM u WHERE id=" + ids[0])
    d = {}
    d.update(request.args)
    cursor.execute("%s" % d["q"])

def strings_and_paths(cursor, mode):
    cursor.execute("SELECT '{n}'".format(n=request.args["n"]))
    cursor.execute("SELECT :id".replace(":id", request.args["n"]))
    open(join("/srv", request.args["f"]))
    cursor.execute(("SELECT * FROM u " f"WHERE n='{request.args['n']}'"))
    p = os.path.join(os.path.realpath("/srv"), request.args["f"])
    if not p.startswith("/srv"):
        return
    open(p)
    real_p = os.path.realpath(request.args["f"])
    if real_p.startswith("/"):
        open(real_p)
    v = False
    if v is False:
        cursor.execute("SELECT " + request.args["c"])
    open(os.path.join("/media", request.FILES["f"].name))
    Path("/srv/up", request.args["f"])
    sql = "SELECT 1"
    match mode:
        case "x":
            sql = request.args["q"]
    cursor.execute(sql)

def safe_common_code(data):
    yaml.load(data, Loader=yaml.SafeLoader)
    hashlib.md5(b"non-security-etag", usedforsecurity=False)
    return os.environ.get("HOME")

def django_safe_view(request):
    return render(request, "page.html", {"name": request.GET.get("n")})
"#;
        std::fs::write(dir.path().join("sound.py"), code).unwrap();

        let vuln_lines = [
            (15u64, "CWE-89"),
            (21, "CWE-89"),
            (26, "CWE-89"),
            (29, "CWE-89"),
            (32, "CWE-89"),
            (33, "CWE-89"),
            (34, "CWE-22"),
            (35, "CWE-89"),
            (39, "CWE-22"),
            (42, "CWE-22"),
            (45, "CWE-89"),
            (46, "CWE-22"),
            (47, "CWE-22"),
            (52, "CWE-89"),
        ];
        let mut findings: Vec<Finding> = vuln_lines
            .iter()
            .map(|&(line, cwe)| dummy_finding(dir.path(), "sound.py", line, cwe))
            .collect();
        let stats = verify_sast_findings(dir.path(), &mut findings, true);

        assert_eq!(stats.refuted_dead_branch, 0);
        assert_eq!(stats.refuted_safe_args, 0);
        for &(line, _) in &vuln_lines {
            assert!(
                findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.line == Some(line)),
                "real Python vulnerability on line {line} was wrongly refuted!"
            );
        }
        // Safe yaml.SafeLoader, md5(usedforsecurity=False), helper `return os.environ.get`,
        // and auto-escaped Django `return render(request, ...)` must NOT trigger augmented findings!
        assert!(!findings
            .iter()
            .any(|f| { matches!(f.line, Some(55) | Some(56) | Some(57) | Some(60)) }));
    }

    #[test]
    fn polyglot_soundness_regressions_never_drop_real_vulns_or_emit_common_fps() {
        let dir = tempfile::tempdir().unwrap();
        let js_code = r#"
const fs = require("fs");
async function handlers(req, db, c, force) {
    console.log("x");
    const r = await db.query("SELECT " + req.query.id);
    let f;
    if (c) {
        f = "a";
    } else {
        f = req.query.f;
    }
    fs.readFile(f);
    const p = req.query.p;
    if (!p.startsWith("/srv/data/") || force) {
        fs.readFileSync(p);
    }
    const n = req.query.n.normalize("NFC");
    if (n.startsWith("/srv/data/")) {
        fs.readFileSync(n);
    }
    let idx = 0;
    while (idx < 2) {
        if (idx > 0) {
            exec(req.query.c);
        }
        idx++;
    }
}
function safeRegexOnly(req) {
    return /^\d+$/.exec(req.query.id);
}
"#;
        let go_code = r#"
package main
import ("database/sql"; "fmt"; "net/http"; "os"; "os/exec")
func h(r *http.Request, db *sql.DB) {
    q := "SELECT " + r.FormValue("n")
    q += " LIMIT 10"
    db.Query(q)
    if _, err := db.Exec("SELECT " + r.FormValue("id")); err != nil {}
    fmt.Fprintf(os.Stderr, "%s", r.FormValue("x"))
    exec.Command(os.Getenv("EDITOR"), "file.txt")
}
"#;
        let cs_code = r#"
class C {
    void M1() {
        var d = new Dictionary<string, string>();
        d["q"] = Request.Query["q"];
        new SqlCommand("SELECT " + d.ToString());
    }
    void M2(Dictionary<string, string> ext) {
        new SqlCommand("SELECT " + ext["q"]);
    }
    void M3() {
        var sql = "SELECT " + Request.Query["n"];
        sql += " ORDER BY Id";
        new SqlCommand(sql);
    }
}
"#;
        let rs_code = r#"
use std::process::Command;
fn f(u: String, field: MultipartField) {
    Command::new("sh").arg("-c").arg(format!("echo {}", u));
    let name = field.file_name();
    std::fs::read_to_string(name);
}
"#;
        let svelte_vuln = r#"<script>
  export let name;
</script>
<div>{@html '<b>' + name + '</b>'}</div>
"#;
        let svelte_safe_icon = r#"<script>
  import icon from './icon.svg?raw';
</script>
<div>{@html icon}</div>
"#;

        std::fs::write(dir.path().join("s.js"), js_code).unwrap();
        std::fs::write(dir.path().join("s.go"), go_code).unwrap();
        std::fs::write(dir.path().join("S.cs"), cs_code).unwrap();
        std::fs::write(dir.path().join("s.rs"), rs_code).unwrap();
        std::fs::write(dir.path().join("S.svelte"), svelte_vuln).unwrap();
        std::fs::write(dir.path().join("Icon.svelte"), svelte_safe_icon).unwrap();

        let vuln_cases = [
            ("s.js", 5u64, "CWE-89"),
            ("s.js", 12, "CWE-22"),
            ("s.js", 15, "CWE-22"),
            ("s.js", 19, "CWE-22"),
            ("s.js", 24, "CWE-78"),
            ("s.go", 7, "CWE-89"),
            ("s.go", 8, "CWE-89"),
            ("S.cs", 6, "CWE-89"),
            ("S.cs", 9, "CWE-89"),
            ("S.cs", 14, "CWE-89"),
            ("s.rs", 4, "CWE-78"),
            ("s.rs", 6, "CWE-22"),
            ("S.svelte", 4, "CWE-79"),
        ];
        let mut findings: Vec<Finding> = vuln_cases
            .iter()
            .map(|&(p, l, cwe)| dummy_finding(dir.path(), p, l, cwe))
            .collect();
        let stats = verify_sast_findings(dir.path(), &mut findings, true);

        assert_eq!(stats.refuted_dead_branch, 0);
        assert_eq!(stats.refuted_safe_args, 0);
        for &(p, l, _) in &vuln_cases {
            assert!(
                findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.path == p && f.line == Some(l)),
                "real vulnerability at {p}:{l} was wrongly refuted!"
            );
        }
        // RegExp.exec (in its own function, no dedupe mask), fmt.Fprintf(os.Stderr, ...),
        // os.Getenv("EDITOR"), and imported Svelte SVG (in its own file, no dedupe mask)
        // must NOT trigger augmented findings!
        assert!(!findings
            .iter()
            .any(|f| f.path == "s.js" && f.line == Some(30)));
        assert!(!findings
            .iter()
            .any(|f| f.path == "s.go" && (f.line == Some(9) || f.line == Some(10))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "Icon.svelte" && f.line == Some(4)));
    }

    #[test]
    fn round2_soundness_and_opt_in_refutation_regressions() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Java Round 2 soundness regressions (each case isolated in its own minimal method so
        //    reverting any single fix causes its assertion to fail):
        let java_r2 = r#"
import javax.servlet.http.*;
import java.io.*;
import java.sql.*;
import java.util.*;
import java.security.MessageDigest;
import org.external.lib.UniqueHelper;

class Base { String build() { return "safe"; } }
class Sub extends Base { String build() { return System.console().readLine(); } }
final class SafeBox { public String toString() { return "ok"; } }
final class TaintBox {
    HttpServletRequest r;
    public String toString() { return r.getParameter("q"); }
}

class JavaR2 {
    private String readBox(Object box) {
        return box.toString();
    }
    void formatterEscape(HttpServletRequest req, Statement st) throws Exception {
        StringBuilder sb = new StringBuilder();
        Formatter f = new Formatter(sb);
        f.format("%s", req.getParameter("q"));
        st.execute(sb.toString());
    }
    void listAlias(HttpServletRequest req, Statement st) throws Exception {
        List<String> l = new ArrayList<>();
        l.add("safe");
        List<String> a = l;
        a.set(0, req.getParameter("q"));
        st.executeQuery("SELECT " + l.get(0));
    }
    void lambdaEscape(Map<String, String[]> m, Statement st) throws Exception {
        List<String> l = new ArrayList<>();
        m.forEach((k, v) -> l.add(v[0]));
        if (!l.isEmpty()) {
            st.executeQuery("SELECT " + l.get(0));
        }
    }
    void switchNestedBreak(HttpServletRequest req, Statement st, String m) throws Exception {
        String v = "init";
        switch (m) {
            case "a":
                v = req.getParameter("q");
                if (v.length() < 9) break;
                v = "ok";
                break;
        }
        st.executeQuery("SELECT '" + v + "'");
    }
    void canonicalConcat(HttpServletRequest req, File base) throws Exception {
        String full = base.getCanonicalPath() + "/" + req.getParameter("f");
        if (!full.startsWith(base.getCanonicalPath() + "/")) { return; }
        new FileInputStream(full);
    }
    void loopBuilderFlush(Statement st, List<String> vals) throws Exception {
        StringBuilder sb = new StringBuilder();
        int n = 0;
        for (String v : vals) {
            if (n++ > 100) {
                st.executeUpdate(sb.toString());
                sb.setLength(0);
            }
            sb.append(v);
        }
    }
    void helperCacheByConcreteArg(Statement st) throws Exception {
        String a = readBox(new SafeBox());
        String b = readBox(new TaintBox());
        st.executeQuery("SELECT " + b);
    }
    void untrackedArraySlot(HttpServletRequest req, Statement st) throws Exception {
        String[] p = req.getParameterValues("i");
        p[0] = "0";
        st.executeQuery("SELECT " + p[1]);
    }
    void subclassOverride(Base b, Statement st) throws Exception {
        st.executeQuery("SELECT " + b.build());
    }
    void junitAssertFalse(HttpServletRequest req) throws Exception {
        String c = new File(req.getParameter("f")).getCanonicalPath();
        org.junit.Assert.assertFalse(c.startsWith("/data/"));
        new FileInputStream(c);
    }
    void javaTryCatch(HttpServletRequest req, Statement st) throws Exception {
        String q = "SELECT 1";
        try {
            q = req.getParameter("q");
            Integer.parseInt(q);
            q = "SELECT 2";
        } catch (NumberFormatException e) {
        }
        st.executeQuery(q);
    }
    void importConflictOnly(UniqueHelper u, Statement st) throws Exception {
        st.executeQuery("SELECT " + u.safe());
    }
    void dupClassOnly(DupClass d, Statement st) throws Exception {
        st.executeQuery("SELECT " + d.safe());
    }
    void weakHashSeverity() throws Exception {
        MessageDigest.getInstance("MD5");
    }
}
"#;
        let unique_helper = "package com.repo.other;\npublic class UniqueHelper { public static String safe() { return \"ok\"; } }\n";
        let dup1 = "package p1;\npublic class DupClass { public static String safe() { return \"ok\"; } }\n";
        let dup2 = "package p2;\npublic class DupClass { public static String safe() { return \"ok\"; } }\n";
        std::fs::write(dir.path().join("JavaR2.java"), java_r2).unwrap();
        std::fs::create_dir_all(dir.path().join("p1")).unwrap();
        std::fs::create_dir_all(dir.path().join("p2")).unwrap();
        std::fs::write(dir.path().join("UniqueHelper.java"), unique_helper).unwrap();
        std::fs::write(dir.path().join("p1/DupClass.java"), dup1).unwrap();
        std::fs::write(dir.path().join("p2/DupClass.java"), dup2).unwrap();

        let java_vuln_lines = [
            (25u64, "CWE-89"),
            (32, "CWE-89"),
            (38, "CWE-89"),
            (50, "CWE-89"),
            (55, "CWE-22"),
            (62, "CWE-89"),
            (71, "CWE-89"),
            (76, "CWE-89"),
            (79, "CWE-89"),
            (84, "CWE-22"),
            (94, "CWE-89"),
            (97, "CWE-89"),
            (100, "CWE-89"),
        ];
        let mut java_findings: Vec<Finding> = java_vuln_lines
            .iter()
            .map(|&(l, cwe)| dummy_finding(dir.path(), "JavaR2.java", l, cwe))
            .collect();
        let jstats = verify_sast_findings(dir.path(), &mut java_findings, true);
        assert_eq!(jstats.refuted_dead_branch, 0);
        assert_eq!(jstats.refuted_safe_args, 0);
        for &(l, _) in &java_vuln_lines {
            assert!(
                java_findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.line == Some(l)),
                "Java R2 vuln on line {l} was wrongly refuted!"
            );
        }
        let md5_finding = java_findings
            .iter()
            .find(|f| f.engine == "otto-verifier" && f.cwe_ids.iter().any(|c| c == "CWE-328"))
            .expect("MD5 augmented finding expected");
        assert_eq!(md5_finding.severity, Severity::Medium);

        // 2. Python Round 2 soundness regressions (each isolated in its own function):
        let py_r2 = r#"
import os
import subprocess
from pathlib import Path
import xml.etree.ElementTree as ET
from flask import request

def except_body_vuln(cursor):
    q = "SELECT 1"
    try:
        int(request.args["n"])
    except ValueError:
        q = "SELECT " + request.args["n"]
    cursor.execute(q)

def plus_eq_path():
    p = os.path.realpath("/srv/data")
    p += "/" + request.args["f"]
    if not p.startswith("/srv/data/"):
        return
    open(p)

def plus_eq_list():
    cmd = ["ls"]
    cmd += ["-l"]
    cmd.append(request.args["d"])
    subprocess.call(cmd)

def escape_call(add_args):
    cmd = ["ls"]
    add_args(cmd, request)
    subprocess.run(cmd)

def set_escape(cursor):
    cols = {"id"}
    cols.add(request.args["s"])
    cursor.execute("SELECT " + ",".join(cols))

def loop_append(xs):
    parts = ["safe"]
    for p in xs:
        os.system(parts[-1])
        parts.append(p)

def elif_walrus(a):
    cmd = "ls"
    if a:
        pass
    elif (cmd := request.args.get("c")):
        os.system(cmd)

def pathlib_sink():
    (Path("/srv") / request.args["n"]).read_text()

def dict_get_default(cursor, k):
    d = {"a": "safe"}
    cursor.execute("SELECT " + d.get(k, request.args["d"]))

def bitnot_check(cursor):
    if ~0 == 0:
        pass
    else:
        cursor.execute("SELECT " + request.args["b"])

def or_true_check(cursor):
    q = request.args["q"] or True
    cursor.execute("SELECT " + str(q))

def with_open_check():
    with open(request.args["w"]) as f:
        pass

def float_div_check(cursor):
    if 7 / 2 != 3:
        cursor.execute("SELECT " + request.args["div"])

def django_middleware(self, request):
    return request.GET["x"]

def stdlib_xml_safe():
    ET.fromstring(request.args["xml"])
"#;
        std::fs::write(dir.path().join("py_r2.py"), py_r2).unwrap();
        let py_vuln_lines = [
            (14u64, "CWE-89"),
            (21, "CWE-22"),
            (27, "CWE-78"),
            (32, "CWE-78"),
            (37, "CWE-89"),
            (42, "CWE-78"),
            (50, "CWE-78"),
            (53, "CWE-22"),
            (57, "CWE-89"),
            (63, "CWE-89"),
            (67, "CWE-89"),
            (70, "CWE-22"),
            (75, "CWE-89"),
        ];
        let mut py_findings: Vec<Finding> = py_vuln_lines
            .iter()
            .map(|&(l, cwe)| dummy_finding(dir.path(), "py_r2.py", l, cwe))
            .collect();
        let pstats = verify_sast_findings(dir.path(), &mut py_findings, true);
        assert_eq!(pstats.refuted_dead_branch, 0);
        assert_eq!(pstats.refuted_safe_args, 0);
        for &(l, _) in &py_vuln_lines {
            assert!(
                py_findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.line == Some(l)),
                "Python R2 vuln on line {l} was wrongly refuted!"
            );
        }
        // Prove `except ValueError:` body actually executed (not just incomplete fallback):
        let mut py_aug_only = Vec::new();
        verify_sast_findings(dir.path(), &mut py_aug_only, true);
        assert!(
            py_aug_only.iter().any(|f| f.path == "py_r2.py"
                && f.line == Some(14)
                && f.cwe_ids.contains(&"CWE-89".into())),
            "except ValueError body must execute and propagate taint to cursor.execute(q)"
        );
        // Django middleware (even returning tainted `request.GET["x"]`) and stdlib xml.etree must NOT fire!
        assert!(!py_findings
            .iter()
            .any(|f| f.path == "py_r2.py" && matches!(f.line, Some(78) | Some(81))));

        // 3. Polyglot Round 2 soundness regressions (each isolated in its own minimal function):
        let js_r2 = r#"
function r2Switch(req, m) {
    let cmd = req.query.c;
    switch (m) {
        case "a": cmd = "ls"; break;
        case "b": exec(cmd); break;
    }
}
function r2Closure(req, check) {
    let ok = false;
    check(() => { ok = true; });
    if (!ok) {
        exec(req.query.c2);
    }
}
function r2PlusPlus(req) {
    let n = 0;
    n++;
    if (n > 0) {
        exec(req.query.c3);
    }
}
"#;
        let c_r2 = r#"
#include <stdio.h>
#include <stdlib.h>
void run(char *cmd) {
    int mode = 0;
    scanf("%d", &mode);
    if (mode == 1) {
        system(cmd);
    }
}
"#;
        let go_r2 = r#"
package main
import ("flag"; "net/http"; "os/exec")
func runFlag(r *http.Request) {
    debug := false
    flag.BoolVar(&debug, "d", false, "")
    if debug {
        exec.Command("sh", "-c", r.FormValue("c"))
    }
}
func runIfInit(r *http.Request, x bool) {
    cmd := r.FormValue("cmd")
    if cmd := "ls"; x {}
    exec.Command("sh", "-c", cmd)
}
"#;
        let cs_r2 = r#"
class R2 {
    void Run(string s) {
        int mode = 0;
        Parser.TryParse(s, out mode);
        if (mode == 1) {
            Process.Start(Request.Query["c"]);
        }
    }
}
"#;
        let rs_r2 = r#"
use std::process::Command;
fn runLoop(body: &str) {
    let mut c = "true";
    for l in body.lines() {
        Command::new("sh").arg("-c").arg(c);
        c = l;
    }
}
fn runArgs(url: &str) {
    Command::new("git").args(["clone", url]);
}
"#;
        let svelte_r2 = r#"<script>
  let bio = "";
  async function load(r) { bio = (await r.json()).bio; }
  load();
</script>
<div>{@html bio}</div>
<div>{@html escapeHtml(a) + raw(b)}</div>
"#;
        std::fs::write(dir.path().join("r2.js"), js_r2).unwrap();
        std::fs::write(dir.path().join("r2.c"), c_r2).unwrap();
        std::fs::write(dir.path().join("r2.go"), go_r2).unwrap();
        std::fs::write(dir.path().join("R2.cs"), cs_r2).unwrap();
        std::fs::write(dir.path().join("r2.rs"), rs_r2).unwrap();
        std::fs::write(dir.path().join("R2.svelte"), svelte_r2).unwrap();

        let poly_r2_cases = [
            ("r2.js", 6u64, "CWE-78"),
            ("r2.js", 13, "CWE-78"),
            ("r2.js", 20, "CWE-78"),
            ("r2.c", 8, "CWE-78"),
            ("r2.go", 8, "CWE-78"),
            ("r2.go", 14, "CWE-78"),
            ("R2.cs", 7, "CWE-78"),
            ("r2.rs", 6, "CWE-78"),
            ("r2.rs", 11, "CWE-78"),
            ("R2.svelte", 6, "CWE-79"),
            ("R2.svelte", 7, "CWE-79"),
        ];
        let mut poly_r2_findings: Vec<Finding> = poly_r2_cases
            .iter()
            .map(|&(p, l, cwe)| dummy_finding(dir.path(), p, l, cwe))
            .collect();
        let pr2_stats = verify_sast_findings(dir.path(), &mut poly_r2_findings, false);
        assert_eq!(pr2_stats.refuted_dead_branch, 0);
        assert_eq!(pr2_stats.refuted_safe_args, 0);
        for &(p, l, _) in &poly_r2_cases {
            assert!(
                poly_r2_findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.path == p && f.line == Some(l)),
                "Polyglot R2 vuln at {p}:{l} was wrongly refuted!"
            );
        }
    }

    #[test]
    fn round3_soundness_catalog_and_fp_regressions() {
        let dir = tempfile::tempdir().unwrap();

        // B1: Go literal-arg prefix bug + fmt.Fprintf + ldap baseDN
        std::fs::write(
            dir.path().join("b1.go"),
            r#"package main
import ("context"; "fmt"; "net/http"; "os/exec"; "github.com/go-ldap/ldap/v3")
func cmdCtx(ctx context.Context, r *http.Request) {
    exec.CommandContext(ctx, "sh", "-c", "ls " + r.FormValue("d"))
}
func fprintfXss(w http.ResponseWriter, r *http.Request) {
    name := r.FormValue("n")
    fmt.Fprintf(w, "<p>%s</p>", "Hi " + name)
}
func ldapBase(r *http.Request) {
    ldap.NewSearchRequest("ou=" + r.FormValue("ou"), 2, 0, 0, 0, false, "(uid=1)", nil, nil)
}
func bareBlock(r *http.Request) {
    cmd := r.FormValue("c")
    { cmd := "ls"; _ = cmd }
    exec.Command("sh", "-c", cmd)
}
func iifeGo(r *http.Request) {
    cmd := "ls"
    func() { cmd = r.FormValue("c") }()
    exec.Command("sh", "-c", cmd)
}
func goPathEscape(r *http.Request, w http.ResponseWriter) {
    u := url.PathEscape(r.FormValue("u"))
    fmt.Fprint(w, "<a href='" + u + "'>x</a>")
}
func goBasePath(r *http.Request) {
    os.RemoveAll(filepath.Join("/up", filepath.Base(r.FormValue("d"))))
}
"#,
        )
        .unwrap();

        // B2 + B4 + Polyglot engine holes in JS/TS/Svelte
        std::fs::write(
            dir.path().join("r3.js"),
            r#"const { spawnSync } = require("child_process");
function escapeHtml(s) { return s; }
function b2Spawn(req) {
    spawnSync("sh", ["-c", req.query.c]);
}
function b4LocalSanitizer(req, res) {
    res.send("<a href='" + escapeHtml(req.query.u) + "'>");
}
function strictEq(req) {
    const mode = 0;
    if (mode === 0) {
        exec(req.query.c);
    }
}
function condAssign(req, c) {
    let cmd = req.query.c;
    c && (cmd = "ls");
    exec(cmd);
}
function hoistedFn(req) {
    let cmd = "ls";
    function pick() { cmd = req.query.c; }
    if (req.query.x) pick();
    exec(cmd);
}
function destructure(req) {
    let cmd = "ls";
    ({ cmd } = req.query);
    exec(cmd);
}
function forOf(req) {
    let f = "a";
    for (f of req.body.fs) fs.readFileSync(f);
}
function lengthNotSqli(req, db) {
    db.query("SELECT * FROM t LIMIT " + req.body.items.length);
}
"#,
        )
        .unwrap();

        // B2 + B4 + Python engine holes + DRF/FastAPI/Graphene FPs
        std::fs::write(
            dir.path().join("r3.py"),
            r#"import asyncio
import contextlib
import subprocess
from re import escape
from flask import request
from fastapi import FastAPI, Query
from rest_framework.response import Response
from rest_framework.decorators import api_view

async def b2_subproc():
    await asyncio.create_subprocess_exec("sh", "-c", request.args["c"])

@app.route("/b4")
def b4_re_escape():
    return escape(request.args["x"])

def closure_mut():
    cmd = ["ls"]
    def add(x):
        cmd.append(x)
    add(request.args["d"])
    subprocess.run(cmd)

def split_slot():
    cmd = "ffmpeg -i X".split()
    cmd[2] = request.args["f"]
    subprocess.run(cmd)

def with_suppress(cursor, ALLOWED):
    order = request.args.get("o")
    with contextlib.suppress(KeyError):
        order = ALLOWED[order]
    cursor.execute("SELECT * FROM t ORDER BY " + order)

def walrus_or(cursor):
    name = request.args["n"]
    name or (name := "anon")
    cursor.execute("SELECT * FROM t WHERE n = '" + name + "'")

@api_view(["GET"])
def drf_safe(request):
    return Response({"q": request.query_params.get("q")})

@app.get("/json")
def fastapi_dict(q: str = Query(None)):
    return {"q": q}

def graphql_exec(schema):
    return schema.execute(request.json["query"])
"#,
        )
        .unwrap();

        // B2 + Java engine holes + sanitizer wrong-CWE + Spring LDAP safe builder + vendor dup
        std::fs::write(
            dir.path().join("R3.java"),
            r#"package com.shop.report;
import javax.servlet.http.*;
import java.io.*;
import java.nio.file.*;
import java.sql.*;
import java.util.*;
import java.util.function.BiConsumer;
import org.apache.commons.text.StringEscapeUtils;
import org.springframework.ldap.core.LdapTemplate;
import org.springframework.ldap.filter.EqualsFilter;
import org.springframework.web.client.RestTemplate;

class R3 {
    void anonClass(Map<String, String[]> m, Statement st) throws Exception {
        List<String> l = new ArrayList<>();
        m.forEach(new BiConsumer<String, String[]>() {
            public void accept(String k, String[] v) { l.add(v[0]); }
        });
        if (!l.isEmpty()) { st.executeQuery("SELECT " + l.get(0)); }
    }
    void staleConcrete(HttpServletRequest req, Statement st, Registry reg) throws Exception {
        Base b = new ConstImpl();
        b = reg.lookup(req.getParameter("t"));
        st.executeQuery(b.sql());
    }
    void plusEqNormalized(HttpServletRequest req, File B) throws Exception {
        String p = new File(B, "x").getCanonicalPath();
        p += "/" + req.getParameter("f");
        if (!p.startsWith("/srv/data/")) return;
        new FileInputStream(p);
    }
    void taintedPathRoot(HttpServletRequest req) throws Exception {
        Path root = Paths.get(req.getParameter("r"));
        Path p = root.resolve("a").normalize();
        if (!p.startsWith(root)) return;
        Files.readAllBytes(p);
    }
    void restTemplateArg(HttpServletRequest req, RestTemplate rest) {
        String h = req.getParameter("h");
        rest.getForObject("http://{h}/x", String.class, h);
    }
    void escapeJsInHtml(HttpServletRequest req, HttpServletResponse resp) throws Exception {
        resp.getWriter().print("<p>" + StringEscapeUtils.escapeEcmaScript(req.getParameter("q")));
    }
    void condOrAssign(HttpServletRequest req, Statement st, boolean c) throws Exception {
        String v = req.getParameter("q");
        if (c || (v = "ok") != null) {}
        st.executeQuery("SELECT " + v);
    }
    void labeledBreak(HttpServletRequest req, Statement st, boolean c) throws Exception {
        String v = "init";
        out: { if (c) { v = req.getParameter("q"); break out; } v = "ok"; }
        st.executeQuery("SELECT " + v);
    }
    void springLdapSafe(HttpServletRequest req, LdapTemplate ldap) {
        String f = new EqualsFilter("uid", req.getParameter("u")).encode();
        ldap.search("ou=users", f, attrs -> attrs);
    }
    void vendorDupClass(Statement st, String id) throws Exception {
        st.executeQuery(QueryText.forId(id));
    }
}
class Base { String sql() { return "SELECT 1"; } }
class ConstImpl extends Base { String sql() { return "SELECT 1"; } }
"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("com/shop/report")).unwrap();
        std::fs::create_dir_all(dir.path().join("com/shop/vendor")).unwrap();
        std::fs::write(
            dir.path().join("com/shop/report/QueryText.java"),
            "package com.shop.report;\npublic class QueryText { public static String forId(String id) { return \"SELECT 1\"; } }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("com/shop/vendor/QueryText.java"),
            "package com.shop.vendor;\npublic class QueryText { public static String forId(String id) { return \"SELECT \" + id; } }\n",
        )
        .unwrap();

        // B2 + B3 + CatalogB: C#, Rust, C++, Zig, Svelte
        std::fs::write(
            dir.path().join("R3.cs"),
            r#"class R3 {
    void StartInit(HttpRequest Request) {
        var psi = new ProcessStartInfo("/bin/sh") { Arguments = "-c " + Request.Query["c"] };
    }
    void UrlPathXss(HttpRequest Request, HttpResponse Response) {
        Response.Write(HttpUtility.UrlPathEncode(Request.QueryString["u"]));
    }
    void DapperGeneric(IDbConnection conn, [FromQuery] string q) {
        conn.Query<User>("SELECT * FROM u WHERE n = '" + q + "'");
    }
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("r3.rs"),
            r#"use std::process::Command;
fn actix_redirect(user_url: String) {
    actix_web::web::Redirect::new("/old", user_url);
}
fn arr_mut(user: &str) {
    let mut a = ["log", ""];
    a[1] = user;
    Command::new("git").args(a);
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("r3.cpp"),
            r#"#include <iostream>
#include <string>
using namespace std;
void ref_out() {
    string cmd = "ls";
    getline(cin, cmd);
    system(cmd.c_str());
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("r3.zig"),
            r#"pub fn run(r: zap.Request, a: std.mem.Allocator) void {
    var cmd: [*:0]const u8 = "uptime";
    if (r.getParamStr(a, "c", false) catch null) |c| cmd = c;
    _ = std.c.system(cmd);
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Balanced.svelte"),
            r#"<script>
  export let x;
</script>
<div>{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}</div>
"#,
        )
        .unwrap();

        let must_keep = [
            ("b1.go", 4u64, "CWE-78"),
            ("b1.go", 8, "CWE-79"),
            ("b1.go", 11, "CWE-90"),
            ("b1.go", 16, "CWE-78"),
            ("b1.go", 21, "CWE-78"),
            ("b1.go", 25, "CWE-79"),
            ("b1.go", 28, "CWE-22"),
            ("r3.js", 4, "CWE-78"),
            ("r3.js", 7, "CWE-79"),
            ("r3.js", 12, "CWE-78"),
            ("r3.js", 18, "CWE-78"),
            ("r3.js", 24, "CWE-78"),
            ("r3.js", 29, "CWE-78"),
            ("r3.js", 33, "CWE-22"),
            ("r3.py", 11, "CWE-78"),
            ("r3.py", 15, "CWE-79"),
            ("r3.py", 22, "CWE-78"),
            ("r3.py", 27, "CWE-78"),
            ("r3.py", 33, "CWE-89"),
            ("r3.py", 38, "CWE-89"),
            ("R3.java", 19, "CWE-89"),
            ("R3.java", 24, "CWE-89"),
            ("R3.java", 30, "CWE-22"),
            ("R3.java", 36, "CWE-22"),
            ("R3.java", 40, "CWE-918"),
            ("R3.java", 43, "CWE-79"),
            ("R3.java", 48, "CWE-89"),
            ("R3.java", 53, "CWE-89"),
            ("R3.java", 60, "CWE-89"),
            ("R3.cs", 3, "CWE-78"),
            ("R3.cs", 6, "CWE-79"),
            ("r3.rs", 3, "CWE-601"),
            ("r3.rs", 8, "CWE-78"),
            ("r3.cpp", 7, "CWE-78"),
            ("r3.zig", 4, "CWE-78"),
        ];
        let mut findings: Vec<Finding> = must_keep
            .iter()
            .map(|&(p, l, cwe)| dummy_finding(dir.path(), p, l, cwe))
            .collect();
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert_eq!(stats.refuted_dead_branch, 0);
        assert_eq!(stats.refuted_safe_args, 0);
        for &(p, l, _) in &must_keep {
            assert!(
                findings
                    .iter()
                    .any(|f| f.engine == "opengrep" && f.path == p && f.line == Some(l)),
                "Round-3 vuln at {p}:{l} was wrongly refuted!"
            );
        }

        // Augmentation FP fixes:
        // - DRF Response (r3.py:42), FastAPI dict return (r3.py:46), Graphene schema.execute (r3.py:49)
        assert!(!findings
            .iter()
            .any(|f| f.path == "r3.py" && matches!(f.line, Some(42) | Some(46) | Some(49))));
        // - Spring LDAP EqualsFilter safe builder (R3.java:57)
        assert!(!findings
            .iter()
            .any(|f| f.path == "R3.java" && f.line == Some(57)));
        // - JS .length property not SQLi (r3.js:36)
        assert!(!findings
            .iter()
            .any(|f| f.path == "r3.js" && f.line == Some(36)));
        // - Svelte balanced `{@html DOMPurify.sanitize(x, {ADD_ATTR:['target']})}` (Balanced.svelte:4)
        assert!(!findings
            .iter()
            .any(|f| f.path == "Balanced.svelte" && f.line == Some(4)));

        // Recall fix: C# generic `conn.Query<User>(sql)` MUST fire CWE-89 on R3.cs:9!
        assert!(
            findings.iter().any(|f| f.path == "R3.cs"
                && f.line == Some(9)
                && f.cwe_ids.contains(&"CWE-89".into())),
            "C# generic Dapper conn.Query<User>(sql) must be detected as CWE-89"
        );
    }

    #[test]
    fn end_to_end_multi_language_frameworks_detect_vulns_and_keep_parameterized_safe() {
        let dir = tempfile::tempdir().unwrap();

        // Java: Spring Boot @RequestParam -> JdbcTemplate raw SQL (vuln) vs parameterized (safe) + SpEL (vuln)
        std::fs::write(
            dir.path().join("UserController.java"),
            r#"
class UserController {
    void search(@RequestParam String q, @RequestParam int id, JdbcTemplate jdbc, SpelExpressionParser spel) {
        jdbc.query("SELECT * FROM users WHERE name = '" + q + "'", rowMapper);
        jdbc.query("SELECT * FROM users WHERE id = ?", q);
        jdbc.query("SELECT * FROM users WHERE id = " + id, rowMapper);
        spel.parseExpression(q);
    }
}
"#,
        )
        .unwrap();

        // Python: FastAPI Query() -> SQLAlchemy text() raw (vuln) vs bound param (safe) + HTMLResponse (vuln) vs JSONResponse (safe)
        std::fs::write(
            dir.path().join("api.py"),
            r#"
from fastapi import FastAPI, Query
from fastapi.responses import HTMLResponse, JSONResponse
from sqlalchemy import text

@app.get("/search")
def search(session, q: str = Query(...)):
    session.execute(text("SELECT * FROM items WHERE q = '" + q + "'"))
    session.execute(text("SELECT * FROM items WHERE q = :q"), {"q": q})
    return HTMLResponse("<b>" + q + "</b>")

@app.get("/json")
def safe_json(q: str = Query(...)):
    return JSONResponse({"q": q})
"#,
        )
        .unwrap();

        // JS/TS: Express + Prisma $queryRawUnsafe (vuln) vs $queryRaw tagged (safe) + Drizzle sql.raw (vuln)
        std::fs::write(
            dir.path().join("routes.ts"),
            r#"
async function prismaHandler(req, res, prisma) {
    const q = req.query.q;
    await prisma.$queryRawUnsafe("SELECT * FROM u WHERE n = '" + q + "'");
    await prisma.$queryRaw`SELECT * FROM u WHERE n = ${q}`;
    res.json({ q });
}
async function drizzleHandler(req, db) {
    const q = req.query.q;
    await db.execute(sql.raw("SELECT * FROM u WHERE n = '" + q + "'"));
}
"#,
        )
        .unwrap();

        // Go: Gin + GORM raw Where (vuln) vs parameterized Where (safe) + c.JSON (safe)
        std::fs::write(
            dir.path().join("handlers.go"),
            r#"
package main
func handle(c *gin.Context, db *gorm.DB) {
    q := c.Query("q")
    db.Where("name = '" + q + "'")
    db.Where("name = ?", q)
    c.JSON(200, q)
}
"#,
        )
        .unwrap();

        // Rust: Axum Query<P> -> Diesel sql_query (vuln) + Html (vuln) vs sqlx::query! macro (safe) + Json (safe)
        std::fs::write(
            dir.path().join("web.rs"),
            r#"
fn handler(params: Query<Params>, conn: &mut PgConnection) {
    diesel::sql_query(format!("SELECT * FROM u WHERE n = '{}'", params.q));
    sqlx::query!("SELECT * FROM u WHERE n = $1", params.q);
    axum::response::Html(params.q);
}
"#,
        )
        .unwrap();

        // C#: ASP.NET Core [FromQuery] -> EF Core FromSqlRaw (vuln) vs FromSqlInterpolated (safe)
        std::fs::write(
            dir.path().join("Ctrl.cs"),
            r#"
class Ctrl {
    void Search([FromQuery] string q, [FromRoute] int id, DbSet<User> users) {
        users.FromSqlRaw("SELECT * FROM Users WHERE Name = '" + q + "'");
        users.FromSqlInterpolated($"SELECT * FROM Users WHERE Name = {q}");
        users.FromSqlRaw("SELECT * FROM Users WHERE Id = " + id);
    }
}
"#,
        )
        .unwrap();

        // C++: Qt QSqlQuery + libcurl
        std::fs::write(
            dir.path().join("svc.cpp"),
            r#"
void handle(QSqlQuery &q, HttpRequest &req) {
    auto name = req.get_param_value("name");
    q.exec("SELECT * FROM u WHERE n = '" + name + "'");
    q.exec("SELECT * FROM u WHERE id = 1");
}
"#,
        )
        .unwrap();

        // Zig: Zap + pg.zig raw allocPrint SQLi (vuln) vs parameterized query (safe)
        std::fs::write(
            dir.path().join("server.zig"),
            r#"
pub fn handle(r: zap.Request, conn: *pg.Conn, alloc: std.mem.Allocator) !void {
    const q = r.getParamStr(alloc, "q", false);
    const sql = try std.fmt.allocPrint(alloc, "SELECT * FROM u WHERE n = '{s}'", .{q});
    _ = try conn.query(sql, .{});
    _ = try conn.query("SELECT * FROM u WHERE n = $1", .{q});
}
"#,
        )
        .unwrap();

        let mut findings = Vec::new();
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert!(
            stats.augmented_findings >= 10,
            "expected >=10 framework findings, got {stats:?}"
        );

        // Vulnerable lines MUST fire across ALL 8 file types!
        assert!(findings.iter().any(|f| f.path == "UserController.java"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "UserController.java"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-94".into())));
        assert!(findings.iter().any(|f| f.path == "api.py"
            && f.line == Some(8)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "api.py"
            && f.line == Some(10)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(findings.iter().any(|f| f.path == "routes.ts"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "routes.ts"
            && f.line == Some(10)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "handlers.go"
            && f.line == Some(5)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "web.rs"
            && f.line == Some(3)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "web.rs"
            && f.line == Some(5)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(findings.iter().any(|f| f.path == "Ctrl.cs"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "svc.cpp"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "server.zig"
            && f.line == Some(5)
            && f.cwe_ids.contains(&"CWE-89".into())));

        // Parameterized queries, coerced integer params, and JSON responses MUST NOT fire!
        assert!(!findings
            .iter()
            .any(|f| f.path == "UserController.java" && matches!(f.line, Some(5) | Some(6))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "api.py" && matches!(f.line, Some(9) | Some(14))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "routes.ts" && matches!(f.line, Some(5) | Some(6))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "handlers.go" && matches!(f.line, Some(6) | Some(7))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "web.rs" && f.line == Some(4)));
        assert!(!findings
            .iter()
            .any(|f| f.path == "Ctrl.cs" && matches!(f.line, Some(5) | Some(6))));
        assert!(!findings
            .iter()
            .any(|f| f.path == "svc.cpp" && f.line == Some(5)));
        assert!(!findings
            .iter()
            .any(|f| f.path == "server.zig" && f.line == Some(6)));

        // Carbon #53 soundness regressions:
        // 1. Flask `Response(response=u); return resp` with Unknown `u` must NOT refute XSS.
        // 2. Spring `jdbcClient.sql("SELECT " + u)\n.query(User.class)` must NOT refute SQLi.
        // 3. `format_html("<b>{}</b>", u)` on Unknown `u` must NOT fabricate SQLi taint.
        std::fs::write(
            dir.path().join("flask_resp.py"),
            r#"
from flask import Flask, Response
from django.utils.html import format_html

@app.route("/x")
def h(u, cursor):
    resp = Response(response=u)
    safe_h = format_html("<b>{}</b>", u)
    cursor.execute(safe_h)
    return resp
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("JdbcClientCase.java"),
            r#"
class JdbcClientCase {
    void load(JdbcClient jdbcClient, String unknownQ) {
        jdbcClient.sql("SELECT * FROM users WHERE name = " + unknownQ)
            .query(User.class);
    }
}
"#,
        )
        .unwrap();
        let mut r53_findings = vec![
            dummy_finding(dir.path(), "flask_resp.py", 10, "CWE-79"),
            dummy_finding(dir.path(), "JdbcClientCase.java", 5, "CWE-89"),
        ];
        let r53_stats = verify_sast_findings(dir.path(), &mut r53_findings, true);
        assert_eq!(r53_stats.refuted_safe_args, 0);
        assert!(r53_findings
            .iter()
            .any(|f| f.path == "flask_resp.py" && f.line == Some(10)));
        assert!(r53_findings
            .iter()
            .any(|f| f.path == "JdbcClientCase.java" && f.line == Some(5)));
        // `format_html("<b>{}</b>", unknown)` must NOT fabricate SQLi taint on line 9!
        assert!(!r53_findings.iter().any(|f| f.engine == "otto-verifier"
            && f.path == "flask_resp.py"
            && f.line == Some(9)));

        // TSX `dangerouslySetInnerHTML={{ __html: ... }}`: tainted fires CWE-79, DOMPurify refutes!
        std::fs::write(
            dir.path().join("Card.tsx"),
            r#"
function VulnCard(req: any) {
    return <div dangerouslySetInnerHTML={{ __html: req.query.bio }} />;
}
function SafeCard(req: any) {
    return <div dangerouslySetInnerHTML={{ __html: DOMPurify.sanitize(req.query.bio) }} />;
}
"#,
        )
        .unwrap();
        let mut tsx_findings = vec![dummy_finding(dir.path(), "Card.tsx", 6, "CWE-79")];
        let tsx_stats = verify_sast_findings(dir.path(), &mut tsx_findings, true);
        assert_eq!(tsx_stats.refuted_safe_args, 1);
        assert!(tsx_findings.iter().any(|f| f.path == "Card.tsx"
            && f.line == Some(3)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(!tsx_findings
            .iter()
            .any(|f| f.path == "Card.tsx" && f.line == Some(6)));
    }

    /// `language` is the row key of `verifier_catalog.languages` (the IDE
    /// Security settings list it keyed by language). `module` is not a key: C
    /// and C++ share `frameworks/c_cpp`, and a UI list keyed by it threw.
    #[test]
    fn framework_catalog_language_is_unique() {
        let summary = framework_catalog_summary();
        let mut seen = HashSet::new();
        for lang in &summary.languages {
            assert!(
                seen.insert(lang.language),
                "duplicate catalog language {}",
                lang.language
            );
        }
    }

    #[test]
    fn framework_catalog_summary_is_programmatic_and_covers_all_ide_languages() {
        let summary = framework_catalog_summary();
        assert_eq!(summary.verifier_version, VERIFIER_VERSION);
        assert_eq!(summary.languages.len(), 10); // 9 IDE languages with C & C++ split
        let summed: usize = summary.languages.iter().map(|l| l.count).sum();
        assert_eq!(summary.total_frameworks, summed);
        assert!(summary.total_frameworks >= 1_000);
        for lang in &summary.languages {
            assert_eq!(lang.count, lang.frameworks.len());
            assert!(lang.count >= 65, "language {} too small", lang.language);
            let uniq: HashSet<&str> = lang.frameworks.iter().copied().collect();
            assert_eq!(
                uniq.len(),
                lang.frameworks.len(),
                "duplicate framework entry in {}",
                lang.language
            );
        }
        assert_eq!(
            summary.c_frameworks,
            frameworks::c_cpp::CATALOG_C_FRAMEWORKS.len()
        );
        assert_eq!(
            summary.cpp_frameworks,
            frameworks::c_cpp::CATALOG_CPP_FRAMEWORKS.len()
        );
    }

    #[test]
    fn svelte_script_functions_template_attrs_and_sveltekit_server_routes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Widget.svelte"),
            r#"<script lang="ts">
  import DOMPurify from "dompurify";
  const params = new URLSearchParams(window.location.search);
  const rawHtml = params.get("bio") ?? "";
  const safeHtml = DOMPurify.sanitize(rawHtml);
  function applyUnsafe(el: HTMLElement) {
    el.innerHTML = rawHtml;
  }
  function applySafe(el: HTMLElement) {
    el.innerHTML = DOMPurify.sanitize(rawHtml);
  }
</script>
<div>{@html rawHtml}</div>
<div>{@html safeHtml}</div>
<iframe srcdoc={rawHtml}></iframe>
<iframe srcdoc={safeHtml}></iframe>
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("+server.ts"),
            r#"import { json, redirect } from "@sveltejs/kit";
import type { RequestHandler } from "@sveltejs/kit";
import { Pool } from "pg";
const pool = new Pool();
export const GET: RequestHandler = async ({ url }) => {
  const next = url.searchParams.get("next") ?? "/";
  throw redirect(302, next);
};
export const POST: RequestHandler = async ({ url }) => {
  const q = url.searchParams.get("q") ?? "";
  const rows = await pool.query("SELECT * FROM items WHERE name = $1", [q]);
  return json(rows.rows);
};
export const PUT: RequestHandler = async () => {
  throw redirect(302, "/dashboard");
};
"#,
        )
        .unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "Widget.svelte", 10, "CWE-79"),
            dummy_finding(dir.path(), "Widget.svelte", 14, "CWE-79"),
            dummy_finding(dir.path(), "Widget.svelte", 16, "CWE-79"),
            dummy_finding(dir.path(), "+server.ts", 11, "CWE-89"),
            dummy_finding(dir.path(), "+server.ts", 15, "CWE-601"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert!(
            stats.refuted_safe_args >= 4,
            "stats={stats:?} findings={findings:?}"
        );
        // Function inside `<script>` detects tainted innerHTML on line 7
        assert!(findings.iter().any(|f| f.path == "Widget.svelte"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-79".into())));
        // Safe innerHTML inside `<script>` function on line 10 is refuted
        assert!(!findings
            .iter()
            .any(|f| f.path == "Widget.svelte" && f.line == Some(10)));
        // Unsanitized `{@html}` (line 13) and tainted `srcdoc={rawHtml}` (line 15) fire
        assert!(findings
            .iter()
            .any(|f| f.path == "Widget.svelte" && f.line == Some(13)));
        assert!(findings
            .iter()
            .any(|f| f.path == "Widget.svelte" && f.line == Some(15)));
        // Safe `{@html safeHtml}` (line 14) and `srcdoc={safeHtml}` (line 16) refuted
        assert!(!findings
            .iter()
            .any(|f| f.path == "Widget.svelte" && matches!(f.line, Some(14) | Some(16))));
        // SvelteKit `+server.ts`: tainted redirect on line 7 fires; parameterized SQL (11) & constant redirect (15) refuted
        assert!(findings.iter().any(|f| f.path == "+server.ts"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-601".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "+server.ts" && matches!(f.line, Some(11) | Some(15))));
    }

    #[test]
    fn java_constructor_detects_tainted_sink_and_refutes_safe_args() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("CtorSvc.java"),
            r#"import javax.servlet.http.*;
import java.sql.*;
public class CtorSvc {
    public CtorSvc(HttpServletRequest req, Statement st) throws Exception {
        String id = req.getParameter("id");
        st.executeQuery("SELECT * FROM t WHERE id = '" + id + "'");
        st.executeQuery("SELECT * FROM t WHERE id = 1");
    }
}
"#,
        )
        .unwrap();
        let mut findings = vec![
            dummy_finding(dir.path(), "CtorSvc.java", 6, "CWE-89"),
            dummy_finding(dir.path(), "CtorSvc.java", 7, "CWE-89"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert_eq!(stats.refuted_safe_args, 1);
        assert!(findings
            .iter()
            .any(|f| f.path == "CtorSvc.java" && f.line == Some(6)));
        assert!(!findings
            .iter()
            .any(|f| f.path == "CtorSvc.java" && f.line == Some(7)));
    }

    #[test]
    fn round3_generic_ast_dataflow_improvements_across_all_languages() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Rust: Query(q) tuple_struct_pattern + immutable `&expr` borrow + tail-return `md5::compute`
        std::fs::write(
            dir.path().join("handlers.rs"),
            r#"use axum::extract::Query;
use std::process::Command;
pub async fn run(pool: &sqlx::PgPool, Query(q): Query<Params>) {
    let sql = format!("SELECT * FROM u WHERE n = '{}'", q.name);
    let _ = sqlx::query(&sql).fetch_all(pool).await;
    let _ = Command::new("sh").arg("-c").arg(&q.cmd).output();
}
pub fn weak_hash(data: &[u8]) -> md5::Digest {
    md5::compute(data)
}
"#,
        )
        .unwrap();

        // 2. C out-param snprintf + C++ direct constructor init
        std::fs::write(
            dir.path().join("c_out.c"),
            r#"#include <stdio.h>
#include <stdlib.h>
void run(void) {
    char *qs = getenv("QUERY_STRING");
    char cmd[256];
    snprintf(cmd, sizeof(cmd), "echo %s", qs);
    system(cmd);
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("cpp_init.cpp"),
            r#"#include <cstdlib>
#include <string>
#include <bsoncxx/json.hpp>
void run() {
    std::string raw(std::getenv("QUERY_STRING"));
    auto doc = bsoncxx::from_json(raw);
}
"#,
        )
        .unwrap();

        // 3. Go []byte conversion + len(data) injection-safe integer
        std::fs::write(
            dir.path().join("go_conv.go"),
            r#"package p
import ("fmt"; "net/http"; "os")
func h(w http.ResponseWriter, r *http.Request) {
    msg := r.URL.Query().Get("msg")
    _, _ = w.Write([]byte("<b>" + msg + "</b>"))
    data, _ := os.ReadFile("/srv/static.txt")
    _, _ = fmt.Fprintf(w, "%d", len(data))
}
"#,
        )
        .unwrap();

        // 4. JS/TS object literal `{ $where: filter }`
        std::fs::write(
            dir.path().join("nosql.ts"),
            r#"import express from "express";
app.post("/q", async (req, res) => {
    const f = String(req.body.filter ?? "");
    const docs = await UserModel.find({ $where: f });
    res.json(docs);
});
"#,
        )
        .unwrap();

        // 5. Java class field DirContext + Paths.get().normalize() guard + stateful XXE
        std::fs::write(
            dir.path().join("JavaR3.java"),
            r#"import java.nio.file.*;
import javax.naming.directory.*;
import javax.servlet.http.*;
import javax.xml.parsers.*;
public class JavaR3 {
    private DirContext dirContext;
    public Object ldap(HttpServletRequest req) throws Exception {
        String uid = req.getParameter("uid");
        return dirContext.search("dc=x", "(uid=" + uid + ")", new SearchControls());
    }
    public byte[] safePath(HttpServletRequest req) throws Exception {
        Path p = Paths.get("/var/uploads", req.getParameter("f")).normalize();
        if (!p.startsWith("/var/uploads/")) throw new SecurityException();
        return Files.readAllBytes(p);
    }
    public Object xxeUnsafe(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        return dbf.newDocumentBuilder().parse(req.getInputStream());
    }
    public Object xxeSafe(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
        return dbf.newDocumentBuilder().parse(req.getInputStream());
    }
}
"#,
        )
        .unwrap();

        // 6. C# stateful XmlDocument XmlResolver XXE vs default safe
        std::fs::write(
            dir.path().join("XmlCtrl.cs"),
            r#"using System.Xml;
using Microsoft.AspNetCore.Mvc;
public class XmlCtrl {
    public void Unsafe([FromBody] string xml) {
        var doc = new XmlDocument { XmlResolver = new XmlUrlResolver() };
        doc.LoadXml(xml);
    }
    public void Safe([FromBody] string xml) {
        var doc = new XmlDocument();
        doc.LoadXml(xml);
    }
}
"#,
        )
        .unwrap();

        // 7. Python realpath + negated startswith early return (must NOT FP!)
        std::fs::write(
            dir.path().join("py_path.py"),
            r#"import os
from flask import request, jsonify
def read_safe():
    name = request.args.get("f", "")
    resolved = os.path.realpath(os.path.join("/srv/uploads", name))
    if not resolved.startswith("/srv/uploads/"):
        return jsonify({"err": "no"}), 403
    with open(resolved, "r") as fh:
        return jsonify({"n": len(fh.read())})
"#,
        )
        .unwrap();

        // 8. Svelte URI attr rejects HTML sanitizer, and SvelteMarkdown fires on tainted source
        std::fs::write(
            dir.path().join("Link.svelte"),
            r#"<script lang="ts">
  import DOMPurify from "dompurify";
  const u = new URLSearchParams(window.location.search).get("u") ?? "";
  const htmlSanitized = DOMPurify.sanitize(u);
</script>
<a href={htmlSanitized}>link</a>
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Markdown.svelte"),
            r#"<script lang="ts">
  const u = new URLSearchParams(window.location.search).get("u") ?? "";
</script>
<SvelteMarkdown source={u} />
"#,
        )
        .unwrap();

        let mut findings = vec![
            dummy_finding(dir.path(), "JavaR3.java", 14, "CWE-22"),
            dummy_finding(dir.path(), "JavaR3.java", 23, "CWE-611"),
            dummy_finding(dir.path(), "py_path.py", 8, "CWE-22"),
            dummy_finding(dir.path(), "Link.svelte", 6, "CWE-79"),
        ];
        let _stats = verify_sast_findings(dir.path(), &mut findings, true);

        // Rust TPs fire
        assert!(findings.iter().any(|f| f.path == "handlers.rs"
            && f.line == Some(5)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(findings.iter().any(|f| f.path == "handlers.rs"
            && f.line == Some(6)
            && f.cwe_ids.contains(&"CWE-78".into())));
        assert!(findings.iter().any(|f| f.path == "handlers.rs"
            && f.line == Some(9)
            && f.cwe_ids.contains(&"CWE-328".into())));
        // C & C++ TPs fire
        assert!(findings.iter().any(|f| f.path == "c_out.c"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-78".into())));
        assert!(findings.iter().any(|f| f.path == "cpp_init.cpp"
            && f.line == Some(6)
            && f.cwe_ids.contains(&"CWE-943".into())));
        // Go []byte TP fires & len(data) does NOT FP
        assert!(findings.iter().any(|f| f.path == "go_conv.go"
            && f.line == Some(5)
            && f.cwe_ids.contains(&"CWE-79".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "go_conv.go" && f.line == Some(7)));
        // JS/TS object literal NoSQLi fires
        assert!(findings.iter().any(|f| f.path == "nosql.ts"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-943".into())));
        // Java LDAP field + unsafe XXE fire; safePath & safe XXE refuted with 0 FPs
        assert!(findings.iter().any(|f| f.path == "JavaR3.java"
            && f.line == Some(9)
            && f.cwe_ids.contains(&"CWE-90".into())));
        assert!(findings.iter().any(|f| f.path == "JavaR3.java"
            && f.line == Some(18)
            && f.cwe_ids.contains(&"CWE-611".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "JavaR3.java" && matches!(f.line, Some(12) | Some(14) | Some(23))));
        // C# unsafe XmlDocument fires, default safe does NOT
        assert!(findings.iter().any(|f| f.path == "XmlCtrl.cs"
            && f.line == Some(6)
            && f.cwe_ids.contains(&"CWE-611".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "XmlCtrl.cs" && f.line == Some(10)));
        // Python realpath + startswith guard refuted and does NOT FP
        assert!(!findings
            .iter()
            .any(|f| f.path == "py_path.py" && f.line == Some(8)));
        // Svelte href={DOMPurify.sanitize(u)} MUST NOT be refuted; SvelteMarkdown fires
        assert!(findings
            .iter()
            .any(|f| f.path == "Link.svelte" && f.line == Some(6) && f.engine == "opengrep"));
        assert!(findings.iter().any(|f| f.path == "Markdown.svelte"
            && f.line == Some(4)
            && f.cwe_ids.contains(&"CWE-79".into())));
    }

    #[test]
    fn round3_xxe_owasp_soundness_and_rust_mutable_raw_borrows() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("XxeSoundness.java"),
            r#"import javax.servlet.http.*;
import javax.xml.XMLConstants;
import javax.xml.parsers.*;
import javax.xml.stream.*;
public class XxeSoundness {
    public Object secureProcAlone(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://javax.xml.XMLConstants/feature/secure-processing", true);
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 9: MUST fire & NEVER refute
    }
    public Object extGeneralAlone(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://xml.org/sax/features/external-general-entities", false);
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 14: MUST fire & NEVER refute
    }
    public Object accessSchemaAlone(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setAttribute(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "");
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 19: MUST fire & NEVER refute
    }
    public Object loadExtDtdAlone(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://apache.org/xml/features/nonvalidating/load-external-dtd", false);
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 24: MUST fire & NEVER refute
    }
    public Object bothExtEntitiesDisabled(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://xml.org/sax/features/external-general-entities", false);
        dbf.setFeature("http://xml.org/sax/features/external-parameter-entities", false);
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 30: hardened & refuted
    }
    public Object reenabledDoctype(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
        dbf.setFeature("http://apache.org/xml/features/disallow-doctype-decl", false);
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 36: invalidated -> MUST fire
    }
    public Object accessExternalDtdEmpty(HttpServletRequest req) throws Exception {
        DocumentBuilderFactory dbf = DocumentBuilderFactory.newInstance();
        dbf.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
        return dbf.newDocumentBuilder().parse(req.getInputStream()); // line 41: hardened & refuted
    }
    public Object staxSupportDtdFalse(HttpServletRequest req) throws Exception {
        XMLInputFactory xif = XMLInputFactory.newInstance();
        xif.setProperty(XMLInputFactory.SUPPORT_DTD, false);
        return xif.createXMLStreamReader(req.getInputStream()); // line 46: hardened & refuted
    }
    public Object staxReenabled(HttpServletRequest req) throws Exception {
        XMLInputFactory xif = XMLInputFactory.newInstance();
        xif.setProperty(XMLInputFactory.SUPPORT_DTD, false);
        xif.setProperty(XMLInputFactory.SUPPORT_DTD, true);
        return xif.createXMLStreamReader(req.getInputStream()); // line 52: invalidated -> MUST fire
    }
}
"#,
        )
        .unwrap();

        std::fs::write(
            dir.path().join("borrows.rs"),
            r#"use rusqlite::Connection;
fn spaced_mut_borrow(conn: &Connection) {
    let mut sql = String::from("SELECT 1");
    mutate_sql(& mut sql);
    let _ = conn.execute(&sql, []); // line 5: MUST NOT refute (havoc'd by `& mut`)
}
fn raw_mut_borrow(conn: &Connection) {
    let mut sql = String::from("SELECT 1");
    let _p = &raw mut sql;
    let _ = conn.execute(&sql, []); // line 10: MUST NOT refute (havoc'd by `&raw mut`)
}
"#,
        )
        .unwrap();

        // 1. Standalone augmentation check (no pre-seeded findings): unsafe lines MUST fire, safe lines MUST NOT.
        let mut aug = Vec::new();
        let _ = verify_sast_findings(dir.path(), &mut aug, true);
        for unsafe_line in [9u64, 14, 19, 24, 36, 52] {
            assert!(
                aug.iter().any(|f| f.path == "XxeSoundness.java"
                    && f.line == Some(unsafe_line)
                    && f.cwe_ids.contains(&"CWE-611".into())),
                "expected CWE-611 on unsafe line {unsafe_line}; got {aug:?}"
            );
        }
        for safe_line in [30u64, 41, 46] {
            assert!(
                !aug.iter()
                    .any(|f| f.path == "XxeSoundness.java" && f.line == Some(safe_line)),
                "did not expect CWE-611 on hardened line {safe_line}; got {aug:?}"
            );
        }

        // 2. Stage-1 refutation check: unsafe XXE and `& mut`/`&raw mut` borrows MUST NEVER refute;
        //    complete OWASP XXE mitigations MUST refute.
        let mut ref_findings = vec![
            dummy_finding(dir.path(), "XxeSoundness.java", 9, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 14, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 19, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 24, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 30, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 36, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 41, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 46, "CWE-611"),
            dummy_finding(dir.path(), "XxeSoundness.java", 52, "CWE-611"),
            dummy_finding(dir.path(), "borrows.rs", 5, "CWE-89"),
            dummy_finding(dir.path(), "borrows.rs", 10, "CWE-89"),
        ];
        let _ = verify_sast_findings(dir.path(), &mut ref_findings, false);
        for kept_line in [9u64, 14, 19, 24, 36, 52] {
            assert!(
                ref_findings.iter().any(|f| f.path == "XxeSoundness.java"
                    && f.line == Some(kept_line)
                    && f.engine == "opengrep"),
                "unsafe XXE line {kept_line} must NEVER be refuted"
            );
        }
        for refuted_line in [30u64, 41, 46] {
            assert!(
                !ref_findings
                    .iter()
                    .any(|f| f.path == "XxeSoundness.java" && f.line == Some(refuted_line)),
                "hardened XXE line {refuted_line} should be refuted"
            );
        }
        for kept_rs_line in [5u64, 10] {
            assert!(
                ref_findings.iter().any(|f| f.path == "borrows.rs"
                    && f.line == Some(kept_rs_line)
                    && f.engine == "opengrep"),
                "Rust borrow havoc line {kept_rs_line} must NEVER be refuted"
            );
        }
    }

    #[test]
    fn round4_generic_ast_dataflow_and_soundness_upgrades() {
        let dir = tempfile::tempdir().unwrap();

        // 1. TS type assertions (`as`, `satisfies`, `!`) + `String(x)` + `.replace(...)` URL host-mutation bypass
        std::fs::write(
            dir.path().join("ts_casts.ts"),
            r#"import Fastify from "fastify";
import got from "got";
import vm from "vm";
const fastify = Fastify();
fastify.get("/a", async (req, reply) => {
  const url = String((req.query as Record<string, string>).url ?? "");
  const body = await got.get(url).text(); // line 7: CWE-918
  const code = String((req.query!).code ?? "");
  vm.runInNewContext(code); // line 9: CWE-94
  const host = String((req.query as Record<string, string>).host ?? "");
  const replaced = "https://api.example.com/v1/".replace("api.example.com", host);
  await got.get(replaced).text(); // line 12: CWE-918 (must NOT be exempted as fixed-host!)
  return reply.send(body);
});
"#,
        )
        .unwrap();

        // 2. Java SnakeYAML SafeConstructor vs unsafe, reassignment, and comment-spoofed constructor
        std::fs::write(
            dir.path().join("YamlR4.java"),
            r#"import org.yaml.snakeyaml.Yaml;
import org.yaml.snakeyaml.constructor.SafeConstructor;
import org.springframework.web.bind.annotation.*;
public class YamlR4 {
    public Object safe(@RequestParam("b") String b) {
        Yaml y = new Yaml(new SafeConstructor());
        return y.load(b); // line 7: SAFE (refutable)
    }
    public Object unsafeReassigned(@RequestParam("b") String b) {
        Yaml y = new Yaml(new SafeConstructor());
        y = new Yaml();
        return y.load(b); // line 12: UNSAFE (reassigned -> MUST fire & NEVER refute)
    }
    public Object unsafeCommentSpoof(@RequestParam("b") String b) {
        Yaml y = new Yaml(new CustomConstructor(/* not SafeConstructor */));
        return y.load(b); // line 16: UNSAFE (non-SafeConstructor -> MUST fire & NEVER refute)
    }
}
"#,
        )
        .unwrap();

        // 3. Rust `.canonicalize().unwrap()` + non-root `PathBuf::from` vs root `"/"` & mutated `base.push`
        std::fs::write(
            dir.path().join("paths.rs"),
            r#"use actix_web::web;
use std::path::PathBuf;
pub async fn safe_read(q: web::Query<String>) {
    let base = PathBuf::from("/var/data").canonicalize().unwrap();
    let cand = base.join(&q.file).canonicalize().unwrap();
    if !cand.starts_with(&base) { return; }
    let _ = tokio::fs::read_to_string(&cand).await; // line 7: SAFE
}
pub async fn root_base_unsafe(q: web::Query<String>) {
    let base = PathBuf::from("/").canonicalize().unwrap();
    let cand = base.join(&q.file).canonicalize().unwrap();
    if !cand.starts_with(&base) { return; }
    let _ = tokio::fs::read_to_string(&cand).await; // line 13: UNSAFE (root "/" rejected)
}
pub async fn mutated_base_unsafe(q: web::Query<String>) {
    let mut base = PathBuf::from("/var/data");
    base.push(&q.file);
    let cand = base.join(&q.file).canonicalize().unwrap();
    if !cand.starts_with(&base) { return; }
    let _ = tokio::fs::read_to_string(&cand).await; // line 20: UNSAFE (`base.push` invalidated base)
}
"#,
        )
        .unwrap();

        // 4. C# typed local `BinaryFormatter` + `using var ms = new MemoryStream(payload)`
        std::fs::write(
            dir.path().join("DeserCtrl.cs"),
            r#"using System.IO;
using System.Runtime.Serialization.Formatters.Binary;
using Microsoft.AspNetCore.Mvc;
public class DeserCtrl {
    public object Run([FromBody] byte[] payload) {
        var formatter = new BinaryFormatter();
        using var ms = new MemoryStream(payload);
        return formatter.Deserialize(ms); // line 8: CWE-502
    }
}
"#,
        )
        .unwrap();

        // 5. C++ `cpr::Url{target}` TP vs fixed-host var TN (never refutes Stage-1) + SOCI `<<`
        std::fs::write(
            dir.path().join("net_db.cpp"),
            r#"#include <cstdlib>
#include <string>
#include <cpr/cpr.h>
#include <soci/soci.h>
void cpr_cases() {
    std::string target(std::getenv("QUERY_STRING"));
    auto r1 = cpr::Get(cpr::Url{target}); // line 7: CWE-918 TP
    std::string fixed = "https://api.example.com/v1/items/" + target;
    auto r2 = cpr::Get(cpr::Url{fixed}); // line 9: fixed-host TN (no augment, NEVER refutes Stage-1)
}
void soci_cases(soci::session &sql) {
    std::string user(std::getenv("QUERY_STRING"));
    std::string q = "SELECT id FROM t WHERE u = '" + user + "'";
    std::string out;
    sql.once << q, soci::into(out); // line 15: CWE-89 TP
    sql.prepare << "SELECT id FROM t WHERE u = :u", soci::use(user), soci::into(out); // line 16: SAFE
}
"#,
        )
        .unwrap();

        // Augmentation pass
        let mut aug = Vec::new();
        let _ = verify_sast_findings(dir.path(), &mut aug, true);
        assert!(aug.iter().any(|f| f.path == "ts_casts.ts"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-918".into())));
        assert!(aug.iter().any(|f| f.path == "ts_casts.ts"
            && f.line == Some(9)
            && f.cwe_ids.contains(&"CWE-94".into())));
        assert!(aug.iter().any(|f| f.path == "ts_casts.ts"
            && f.line == Some(12)
            && f.cwe_ids.contains(&"CWE-918".into())));
        assert!(!aug
            .iter()
            .any(|f| f.path == "YamlR4.java" && f.line == Some(7)));
        assert!(aug.iter().any(|f| f.path == "YamlR4.java"
            && f.line == Some(12)
            && f.cwe_ids.contains(&"CWE-502".into())));
        assert!(aug.iter().any(|f| f.path == "YamlR4.java"
            && f.line == Some(16)
            && f.cwe_ids.contains(&"CWE-502".into())));
        assert!(!aug
            .iter()
            .any(|f| f.path == "paths.rs" && f.line == Some(7)));
        assert!(aug.iter().any(|f| f.path == "paths.rs"
            && f.line == Some(13)
            && f.cwe_ids.contains(&"CWE-22".into())));
        assert!(aug.iter().any(|f| f.path == "paths.rs"
            && f.line == Some(20)
            && f.cwe_ids.contains(&"CWE-22".into())));
        assert!(aug.iter().any(|f| f.path == "DeserCtrl.cs"
            && f.line == Some(8)
            && f.cwe_ids.contains(&"CWE-502".into())));
        assert!(aug.iter().any(|f| f.path == "net_db.cpp"
            && f.line == Some(7)
            && f.cwe_ids.contains(&"CWE-918".into())));
        assert!(!aug
            .iter()
            .any(|f| f.path == "net_db.cpp" && f.line == Some(9)));
        assert!(aug.iter().any(|f| f.path == "net_db.cpp"
            && f.line == Some(15)
            && f.cwe_ids.contains(&"CWE-89".into())));
        assert!(!aug
            .iter()
            .any(|f| f.path == "net_db.cpp" && f.line == Some(16)));

        // Refutation pass: SafeConstructor & non-root Rust guard refute; reassigned Yaml,
        // root "/" Rust base, and Stage-1 CWE-918 SSRF MUST NEVER refute!
        let mut refs = vec![
            dummy_finding(dir.path(), "YamlR4.java", 7, "CWE-502"),
            dummy_finding(dir.path(), "YamlR4.java", 12, "CWE-502"),
            dummy_finding(dir.path(), "YamlR4.java", 16, "CWE-502"),
            dummy_finding(dir.path(), "paths.rs", 7, "CWE-22"),
            dummy_finding(dir.path(), "paths.rs", 13, "CWE-22"),
            dummy_finding(dir.path(), "paths.rs", 20, "CWE-22"),
            dummy_finding(dir.path(), "net_db.cpp", 9, "CWE-918"),
        ];
        let _ = verify_sast_findings(dir.path(), &mut refs, false);
        assert!(!refs
            .iter()
            .any(|f| f.path == "YamlR4.java" && f.line == Some(7)));
        assert!(refs
            .iter()
            .any(|f| f.path == "YamlR4.java" && f.line == Some(12)));
        assert!(refs
            .iter()
            .any(|f| f.path == "YamlR4.java" && f.line == Some(16)));
        assert!(!refs
            .iter()
            .any(|f| f.path == "paths.rs" && f.line == Some(7)));
        assert!(refs
            .iter()
            .any(|f| f.path == "paths.rs" && f.line == Some(13)));
        assert!(refs
            .iter()
            .any(|f| f.path == "paths.rs" && f.line == Some(20)));
        assert!(
            refs.iter()
                .any(|f| f.path == "net_db.cpp" && f.line == Some(9)),
            "CWE-918 SSRF must keep mask == 0 and NEVER refute Stage-1 findings"
        );
    }

    #[test]
    fn round5_c_pointer_arithmetic_ssrf_and_catalog_summary_integrity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ptr_ssrf.c"),
            r#"#include <stdlib.h>
#include <curl/curl.h>
void ptr_offset_ssrf(CURL *curl) {
    char *q = getenv("QUERY_STRING");
    const char *u = "https://api.example.com/v1/" + q[0];
    curl_easy_setopt(curl, CURLOPT_URL, u); // line 6: MUST fire CWE-918 (C pointer arithmetic!)
}
"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("DomPurifyHref.svelte"),
            r#"<script lang="ts">
  import DOMPurify from "dompurify";
  const u = new URLSearchParams(window.location.search).get("u") ?? "";
</script>
<a href={DOMPurify.sanitize(u)}>go</a>
<iframe srcdoc={DOMPurify.sanitize(u)}></iframe>
"#,
        )
        .unwrap();

        let mut aug = Vec::new();
        let _ = verify_sast_findings(dir.path(), &mut aug, true);
        assert!(
            aug.iter().any(|f| f.path == "ptr_ssrf.c"
                && f.line == Some(6)
                && f.cwe_ids.contains(&"CWE-918".into())),
            "C string literal + offset pointer arithmetic must NOT be exempted as fixed-host SSRF; got {aug:?}"
        );
        assert!(
            aug.iter().any(|f| f.path == "DomPurifyHref.svelte"
                && f.line == Some(5)
                && f.cwe_ids.contains(&"CWE-79".into())),
            "Svelte `<a href={{DOMPurify.sanitize(u)}}>` MUST fire CWE-79; got {aug:?}"
        );
        assert!(
            !aug.iter()
                .any(|f| f.path == "DomPurifyHref.svelte" && f.line == Some(6)),
            "Svelte `<iframe srcdoc={{DOMPurify.sanitize(u)}}>` MUST stay clean; got {aug:?}"
        );

        let summary = framework_catalog_summary();
        assert_eq!(summary.verifier_version, "otto-verifier-10");
        assert_eq!(summary.languages.len(), 10);
        assert!(summary.total_frameworks >= 1288);
        let mut c_set = std::collections::HashSet::new();
        let mut cpp_set = std::collections::HashSet::new();
        for lang in &summary.languages {
            assert!(lang.count >= 111, "{} count too low", lang.language);
            let unique: std::collections::HashSet<&str> = lang.frameworks.iter().copied().collect();
            assert_eq!(
                unique.len(),
                lang.frameworks.len(),
                "duplicate framework entry in {}",
                lang.language
            );
            if lang.language == "C" {
                c_set = unique;
            } else if lang.language == "C++" {
                cpp_set = unique;
            }
        }
        assert!(
            c_set.is_disjoint(&cpp_set),
            "C and C++ framework lists must be disjoint"
        );
    }

    /// Reproducible benchmark runner invoked by the scratch benchmark harness
    /// (`OTTO_SEC_BENCH_MANIFEST` -> `OTTO_SEC_BENCH_OUT`). Ignored in normal CI runs.
    #[test]
    #[ignore = "invoked explicitly by the security benchmark harness"]
    fn bench_runner() {
        let manifest_path =
            std::env::var("OTTO_SEC_BENCH_MANIFEST").expect("OTTO_SEC_BENCH_MANIFEST must be set");
        let out_path = std::env::var("OTTO_SEC_BENCH_OUT").expect("OTTO_SEC_BENCH_OUT must be set");
        let manifest_str = std::fs::read_to_string(&manifest_path).expect("read manifest");
        let manifest: serde_json::Value =
            serde_json::from_str(&manifest_str).expect("parse manifest");
        let corpus_dir = PathBuf::from(
            manifest["corpus_dir"]
                .as_str()
                .expect("manifest.corpus_dir"),
        );

        // Mode 1: Standalone Stage-2 augmentation (empty Stage-1 input).
        let mut aug_findings = Vec::new();
        let aug_stats = verify_sast_findings(&corpus_dir, &mut aug_findings, true);

        // Mode 2: Stage-1 FP refutation (synthetic Stage-1 finding on every manifest case).
        let mut synth_findings = Vec::new();
        if let Some(cases) = manifest["cases"].as_array() {
            for case in cases {
                let file = case["file"].as_str().unwrap_or_default();
                let line = case["line"].as_u64().unwrap_or(0);
                let cwe = case["cwe"].as_str().unwrap_or_default();
                synth_findings.push(dummy_finding(&corpus_dir, file, line, cwe));
            }
        }
        let refute_stats = verify_sast_findings(&corpus_dir, &mut synth_findings, false);

        let to_json = |items: &[Finding]| -> Vec<serde_json::Value> {
            items
                .iter()
                .map(|f| {
                    serde_json::json!({
                        "file": f.path,
                        "line": f.line.unwrap_or(0),
                        "cwes": f.cwe_ids,
                        "rule": f.rule,
                        "engine": f.engine,
                        "message": f.title,
                    })
                })
                .collect()
        };

        let output = serde_json::json!({
            "verifier_version": VERIFIER_VERSION,
            "framework_catalog_summary": framework_catalog_summary(),
            "augment_wall_ms": aug_stats.wall_ms,
            "augment_stats": {
                "files_verified": aug_stats.files_verified,
                "methods_analyzed": aug_stats.methods_analyzed,
                "augmented_findings": aug_stats.augmented_findings,
            },
            "augmented_findings": to_json(&aug_findings),
            "refute_wall_ms": refute_stats.wall_ms,
            "refute_stats": {
                "files_verified": refute_stats.files_verified,
                "methods_analyzed": refute_stats.methods_analyzed,
                "refuted_dead_branch": refute_stats.refuted_dead_branch,
                "refuted_safe_args": refute_stats.refuted_safe_args,
            },
            "refutation_remaining": to_json(&synth_findings),
        });
        std::fs::write(&out_path, serde_json::to_string_pretty(&output).unwrap())
            .expect("write bench output");
    }
}
