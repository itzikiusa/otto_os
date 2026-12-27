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
mod flows;
mod folder_checks;
pub(crate) mod frameworks;
mod go_calls;
mod go_cross;
mod go_project;
mod go_safety;
mod js_checks;
mod js_ciphers;
mod js_errors;
mod js_flow;
mod js_project;
pub(crate) mod js_proof;
mod js_rate;
mod js_tls;
mod js_url;
pub(crate) mod polyglot;
mod polyglot_detectors;
pub(crate) mod python;
mod regex_ambiguity;
pub(crate) mod regex_check;
mod response_type;
mod rust_flow;
mod url_safety;

pub use frameworks::{framework_catalog_summary, FrameworkCatalogSummary, LanguageCatalogSummary};

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use globset::GlobSet;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::engine::{is_base_excluded_dir, path_has_base_excluded_dir};
use crate::incremental::EXTRA_PRUNED_BUILD_DIRS;
use crate::{Check, Finding, FindingRelevance, ReachState, ReachStep, Reachability, Severity};

use self::eval::{cwe_to_mask, parse_java, Env, MethodAnalysis, MethodEvaluator, ProjectIndex};
use self::polyglot::PolyLang;

const MAX_SOURCE_BYTES: u64 = 256 * 1024;
/// Stack size for verifier worker threads (8 MiB instead of the 2 MiB default on macOS/Linux)
/// so deeply nested ASTs never risk overflowing worker thread stacks.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
/// Version token included in the Opengrep incremental cache key whenever verifier behavior changes.
pub(crate) const VERIFIER_VERSION: &str = "otto-verifier-49";

/// Injection / dataflow CWEs eligible for Stage-2 deterministic taint refutation.
/// Static crypto/PRNG configuration findings (CWE-326/327/328/330) are never refuted by dataflow
/// argument checks. Cookie flags (CWE-614) are, where the verifier reads them from the call.
const DATAFLOW_CWES: &[&str] = &[
    "CWE-22", "CWE-23", "CWE-36", "CWE-78", "CWE-79", "CWE-80", "CWE-81", "CWE-83", "CWE-89",
    "CWE-90", "CWE-94", "CWE-95", "CWE-113", "CWE-120", "CWE-501", "CWE-502", "CWE-601", "CWE-611",
    "CWE-470", "CWE-614", "CWE-643", "CWE-918", "CWE-943",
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
    /// Refuted Stage-1 findings, marked low confidence with the reason, so callers can keep them
    /// reviewable instead of losing them.
    pub refuted: Vec<Finding>,
    /// `(path, line)` of kept Stage-1 findings in functions that were read to the end without
    /// outside input reaching the line. Java and Python have their own analysis and are left out.
    pub quiet_lines: HashSet<(String, u64)>,
    /// Those of them where the value is what a function nobody read returned.
    pub guessed_lines: HashSet<(String, u64)>,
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
    verify_sast_findings_with_files(root, findings, opts, None)
}

/// Runs the deterministic Stage-2 static verifier, optionally reusing a pre-collected list of
/// root-relative workspace files from a shared single-pass filesystem walk.
pub fn verify_sast_findings_with_files(
    root: &Path,
    findings: &mut Vec<Finding>,
    opts: &VerifyOptions<'_>,
    precollected_files: Option<&[String]>,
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
        collect_target_files(
            root,
            opts.selected_files,
            precollected_files,
            exclude_set.as_ref(),
            opts.cancel,
        )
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
    let go = go_calls::GoProject::on_disk(root);
    let py_called = python::PyCalledSinks::default();
    let part_a_results = analyze_files_parallel(
        root,
        &flagged_files,
        (&project, &go, Some(&py_called)),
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
    let mut sources: HashMap<String, String> = HashMap::new();
    for finding in findings.drain(..) {
        if finding.check == Check::Sast && finding.engine == "opengrep" {
            if let Some(line) = finding.line {
                if let Some(reason) = refute_static_opengrep_fp(&finding, line, root, &mut sources)
                {
                    stats.refuted_safe_args += 1;
                    stats.refuted.push(refuted(finding, reason));
                    continue;
                }
            }
        }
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
        let Some((span, analysis)) = methods
            .iter()
            .filter(|((start, end), _)| line >= *start && line <= *end)
            .min_by_key(|((start, end), _)| end.saturating_sub(*start))
        else {
            kept.push(finding);
            continue;
        };
        let finding_mask = finding
            .cwe_ids
            .iter()
            .fold(0u32, |acc, c| acc | cwe_to_mask(c));
        if analysis.fixed_args_on_line(line, finding_mask) {
            let source = sources.entry(finding.path.clone()).or_insert_with(|| {
                std::fs::read_to_string(root.join(&finding.path)).unwrap_or_default()
            });
            if has_single_statement(&finding.path, source, line) {
                stats.refuted_safe_args += 1;
                stats.refuted.push(refuted(
                    finding,
                    "Otto's code check: every value reaching this call is constant.",
                ));
                continue;
            }
        }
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
            stats.refuted.push(refuted(
                finding,
                "Otto's code check: this line sits in a branch that never runs.",
            ));
            continue;
        }
        let source = sources.entry(finding.path.clone()).or_insert_with(|| {
            std::fs::read_to_string(root.join(&finding.path)).unwrap_or_default()
        });
        // Check 2: If a sink observation in our interpreter ALSO flagged this line + CWE, keep it!
        let confirmed_by_sink = analysis
            .detected_sinks
            .iter()
            .any(|s| s.line == line && finding.cwe_ids.iter().any(|c| c == s.cwe));
        if !confirmed_by_sink && is_range_safe(analysis, methods, &finding, finding_mask, source) {
            stats.refuted_safe_args += 1;
            stats.refuted.push(refuted(
                finding,
                "Otto's code check: every value reaching this call is constant or sanitized.",
            ));
            continue;
        }
        if confirmed_by_sink {
            kept.push(finding);
            continue;
        }
        // Check 3: Refute ONLY when one or more modeled sinks for this finding's exact line and
        // CWE mask were evaluated AND every evaluated argument across all matching sinks on this
        // line is provably safe. Never fall back to nearby lines or arbitrary call arguments.
        // Sinks are recorded per line, so a safe one proves nothing about a second statement there.
        if all_sink_args_on_line_safe(analysis, line, finding_mask)
            && has_single_statement(&finding.path, source, line)
        {
            stats.refuted_safe_args += 1;
            stats.refuted.push(refuted(
                finding,
                "Otto's code check: every value reaching this call is constant or sanitized.",
            ));
            continue;
        }
        if let Some(end) = finding.end_line.filter(|end| *end > line) {
            if finding.path.ends_with(".java")
                && (all_statements_safe(analysis, source, line, end, finding_mask)
                    || (*span == (line, end)
                        && whole_method_safe(&finding.path, analysis, source, *span, finding_mask)))
            {
                stats.refuted_safe_args += 1;
                stats.refuted.push(refuted(
                    finding,
                    "Otto's code check: every value reaching this call is constant or sanitized.",
                ));
                continue;
            }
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
        let part_b_results = analyze_files_parallel(
            root,
            &unanalyzed,
            (&project, &go, Some(&py_called)),
            true,
            None,
            opts.cancel,
        );
        if is_cancelled(opts.cancel) {
            stats.wall_ms = started.elapsed().as_millis() as u64;
            return stats;
        }
        for (rel_path, methods) in part_b_results {
            stats.files_verified += 1;
            stats.methods_analyzed += methods.len();
            file_analyses.insert(rel_path, methods);
        }
        for f in findings.iter().filter(|f| f.engine == "opengrep") {
            let (Some(line), Some(methods)) = (f.line, file_analyses.get(&f.path)) else {
                continue;
            };
            if is_quiet(methods, f, line) {
                stats.quiet_lines.insert((f.path.clone(), line));
                if is_guessed(methods, f, line) {
                    stats.guessed_lines.insert((f.path.clone(), line));
                }
            }
        }
        let root_str = root.to_string_lossy().into_owned();
        // Deduplicate `otto-verifier` findings against itself by `(path, cwe, line)` while
        // STILL emitting alongside Stage-1 (`opengrep`) findings so `consensus` can corroborate
        // and upgrade findings even if `audit_notes` demotes a low-confidence Opengrep rule.
        let mut emitted_by_verifier: HashMap<(String, String), HashSet<u64>> = HashMap::new();
        for existing in findings.iter() {
            if existing.engine != "otto-verifier"
                || existing.relevance == Some(FindingRelevance::LowConfidence)
            {
                continue;
            }
            let Some(l) = existing.line else {
                continue;
            };
            for cwe in &existing.cwe_ids {
                emitted_by_verifier
                    .entry((existing.path.clone(), cwe.clone()))
                    .or_default()
                    .insert(l);
            }
        }
        let mut called = collect_cross_file_sinks(
            root,
            &project,
            &py_called,
            &all_supported_files,
            &file_analyses,
            opts,
            exclude_set.as_ref(),
            &mut stats.quiet_lines,
            &mut stats.guessed_lines,
        );
        for (rel_path, _) in all_supported_files {
            let called_for_file = called.remove(&rel_path).unwrap_or_default();
            let methods = file_analyses.get(&rel_path);
            if methods.is_none() && called_for_file.is_empty() {
                continue;
            }
            let own = methods
                .into_iter()
                .flatten()
                .flat_map(|(_, analysis)| analysis.detected_sinks.iter().map(|s| (s, None)));
            let cross = called_for_file.iter().map(|(s, r)| (s, r.clone()));
            // Emit cross-file findings first so they carry FlowReported reachability even if
            // a same-line single-file sink also exists.
            for (sink, reachability) in cross.chain(own) {
                let key = (rel_path.clone(), sink.cwe.to_string());
                if !emitted_by_verifier
                    .entry(key)
                    .or_default()
                    .insert(sink.line)
                {
                    continue;
                }
                let identity = format!(
                    "otto-verifier\0{root_str}\0{rel_path}\0{}\0{}",
                    sink.rule_id, sink.line
                );
                let mut cwe_ids = vec![sink.cwe.to_owned()];
                if (sink.rule_id.contains("template-injection") || sink.rule_id.contains("ssti"))
                    && !cwe_ids.iter().any(|c| c == "CWE-1336")
                {
                    cwe_ids.push("CWE-1336".into());
                } else if sink.rule_id == "otto.verifier.js.active-url" {
                    // The same link can run `javascript:` or leave the site.
                    cwe_ids.push("CWE-601".into());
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
                    reachability,
                    suppressions: Vec::new(),
                });
                stats.augmented_findings += 1;
            }
        }
    }

    stats.wall_ms = started.elapsed().as_millis() as u64;
    stats
}

#[allow(clippy::too_many_arguments)]
fn collect_cross_file_sinks(
    root: &Path,
    project: &ProjectIndex,
    py_called: &python::PyCalledSinks,
    all_supported_files: &[(String, PathBuf)],
    file_analyses: &HashMap<String, FileMethodAnalyses>,
    opts: &VerifyOptions<'_>,
    exclude_set: Option<&globset::GlobSet>,
    quiet_lines: &mut HashSet<(String, u64)>,
    guessed_lines: &mut HashSet<(String, u64)>,
) -> HashMap<String, Vec<(eval::SinkObservation, Option<Reachability>)>> {
    let mut called: HashMap<String, Vec<(eval::SinkObservation, Option<Reachability>)>> =
        HashMap::new();
    let make_flow_reach = |target_rel: &str,
                           target_line: u64,
                           caller_rel: Option<String>,
                           caller_line: Option<u64>|
     -> Reachability {
        let mut steps = Vec::new();
        if let Some(c_rel) = caller_rel {
            steps.push(ReachStep {
                root_index: None,
                symbol: Some("entry".into()),
                path: Some(c_rel),
                line: caller_line,
            });
        }
        steps.push(ReachStep {
            root_index: None,
            symbol: Some("sink".into()),
            path: Some(target_rel.to_owned()),
            line: Some(target_line),
        });
        Reachability {
            state: ReachState::FlowReported,
            steps,
            truncated: false,
        }
    };
    let mut record_cross_sinks =
        |rel: String,
         hits: Vec<(eval::SinkObservation, Option<String>, Option<u64>)>,
         quiet: &mut HashSet<(String, u64)>,
         guessed: &mut HashSet<(String, u64)>| {
            for (sink, caller_rel, caller_line) in hits {
                quiet.remove(&(rel.clone(), sink.line));
                guessed.remove(&(rel.clone(), sink.line));
                let reach = make_flow_reach(&rel, sink.line, caller_rel, caller_line);
                called
                    .entry(rel.clone())
                    .or_default()
                    .push((sink, Some(reach)));
            }
        };
    // 1. Java cross-file sinks (ProjectIndex)
    for (path, sinks) in project.take_called_sinks() {
        if let Ok(rel_path) = path.strip_prefix(root) {
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            let hits = sinks.into_iter().map(|s| (s, None, None)).collect();
            record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
        }
    }
    // 2. Python cross-file sinks (PyCalledSinks)
    for (path, hits) in py_called.take_called_sinks() {
        if let Ok(rel_path) = path.strip_prefix(root) {
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
        }
    }
    // 3. JS/TS/TSX/Angular/Svelte cross-file sinks
    for (rel, hits) in js_project::cross_file_sinks(root, all_supported_files, opts, exclude_set) {
        record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
    }
    // 4. Go project-wide config & template-text checks (before go_cross so the specific
    //    `template-injection` rule_id is preferred over generic `code-injection` on the same line)
    for (rel, sinks) in
        go_project::answers(root, all_supported_files, file_analyses, opts, exclude_set)
    {
        let hits = sinks.into_iter().map(|s| (s, None, None)).collect();
        record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
    }
    // 4b. Go cross-file & cross-package sinks
    for (rel, hits) in go_cross::cross_file_sinks(root, all_supported_files, opts, exclude_set) {
        record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
    }
    // 4c. Systems languages cross-file sinks (C#, Rust, C, C++, Zig)
    for (rel, sinks) in polyglot::sys_cross_file_sinks(root, all_supported_files, opts) {
        let hits = sinks.into_iter().map(|s| (s, None, None)).collect();
        record_cross_sinks(rel, hits, quiet_lines, guessed_lines);
    }
    // 5. JS rate-limiting checks
    for (rel, sinks) in js_rate::missing_limits(root, all_supported_files, opts, exclude_set) {
        called
            .entry(rel)
            .or_default()
            .extend(sinks.into_iter().map(|s| (s, None)));
    }
    called
}

fn is_supported_source_path(path: &str) -> bool {
    path.ends_with(".java") || path.ends_with(".py") || PolyLang::from_path(path).is_some()
}

/// True when the function around `line` was read to the end and nothing hostile reached the finding.
fn is_quiet(methods: &FileMethodAnalyses, f: &Finding, line: u64) -> bool {
    let end = f.end_line.unwrap_or(line).max(line);
    // `new RegExp(key.split(",").filter(x => x))`: a callback on the line has its own, quiet entry.
    let sink = |a: &MethodAnalysis| {
        a.detected_sinks
            .iter()
            .any(|s| (line..=end).contains(&s.line))
    };
    !methods.iter().any(|(_, a)| sink(a))
        && methods
            .iter()
            .filter(|((from, to), _)| (*from..=*to).contains(&line))
            .min_by_key(|((from, to), _)| to.saturating_sub(*from))
            .is_some_and(|(_, a)| {
                !a.out_of_budget && (line..=end).any(|l| a.reachable_lines.contains(&l))
            })
}

/// True when the finding's weakness has a sink on these lines whose value came from a function
/// nobody read.
fn is_guessed(methods: &FileMethodAnalyses, f: &Finding, line: u64) -> bool {
    let end = f.end_line.unwrap_or(line).max(line);
    let kinds = f.cwe_ids.iter().fold(0, |m, c| m | cwe_to_mask(c)) & eval::GUESSED;
    methods.iter().any(|(_, a)| {
        a.line_sink_args.iter().any(|((at, mask), args)| {
            mask & kinds != 0 && (line..=end).contains(at) && args.iter().any(eval::is_guess)
        })
    })
}

/// Marks a refuted Stage-1 finding as low confidence and says why.
fn refuted(mut finding: Finding, reason: &str) -> Finding {
    finding.relevance = Some(FindingRelevance::LowConfidence);
    finding.mitigation_reason = Some(reason.into());
    finding
}

/// True when 1-based `line` provably holds at most one statement, ignoring quotes and comments.
fn has_single_statement(path: &str, source: &str, line: u64) -> bool {
    let Some(text) = source.lines().nth((line as usize).saturating_sub(1)) else {
        return false;
    };
    let mut quote = None;
    let mut escaped = false;
    let mut statements = 0;
    let mut in_statement = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quote.is_none() {
            let comment = if path.ends_with(".py") {
                c == '#'
            } else {
                c == '/' && chars.peek() == Some(&'/')
            };
            if comment {
                break;
            }
        }
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (_, '\\') => escaped = true,
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => {
                quote = Some(c);
                in_statement = true;
            }
            (None, ';') => {
                statements += usize::from(in_statement);
                in_statement = false;
            }
            (None, _) if c.is_alphanumeric() => in_statement = true,
            _ => {}
        }
    }
    let open_raw_string = quote == Some('`')
        && path.ends_with(".go")
        && source
            .lines()
            .take(line as usize - 1)
            .map(|before| before.matches('`').count())
            .sum::<usize>()
            % 2
            == 0;
    (quote.is_none() || open_raw_string) && statements + usize::from(in_statement) <= 1
}

/// A Python match over several lines: one statement, or a flow that ends at its sink. Safe when
/// the last line (or the one statement) holds a known sink and every known sink of the kind in
/// the range gets safe values.
fn is_range_safe(
    analysis: &MethodAnalysis,
    methods: &FileMethodAnalyses,
    finding: &Finding,
    mask: u32,
    source: &str,
) -> bool {
    let (Some(from), Some(to)) = (finding.line, finding.end_line) else {
        return false;
    };
    if to <= from || mask == 0 || !finding.path.ends_with(".py") {
        return false;
    }
    let same_method = |line: u64| {
        methods
            .iter()
            .filter(|((start, end), _)| line >= *start && line <= *end)
            .min_by_key(|((start, end), _)| end.saturating_sub(*start))
            .is_some_and(|(_, a)| std::ptr::eq(a, analysis))
    };
    if !(from..=to).all(same_method)
        || analysis
            .detected_sinks
            .iter()
            .any(|s| (from..=to).contains(&s.line) && finding.cwe_ids.iter().any(|c| c == s.cwe))
    {
        return false;
    }
    let sinks: HashSet<u64> = analysis
        .line_sink_args
        .keys()
        .filter(|(line, kinds)| (from..=to).contains(line) && kinds & mask != 0)
        .map(|(line, _)| *line)
        .collect();
    let ends_at_sink = sinks.contains(&to) && has_single_statement(&finding.path, source, to);
    (ends_at_sink || python::is_one_statement(source, from, to))
        && !sinks.is_empty()
        && sinks
            .iter()
            .all(|&line| all_sink_args_on_line_safe(analysis, line, mask))
}

/// Some rules mark the whole method instead of the call. Every line in it that names such a call
/// must be a sink with only safe arguments.
fn whole_method_safe(
    path: &str,
    analysis: &MethodAnalysis,
    source: &str,
    (first, last): (u64, u64),
    cwe_mask: u32,
) -> bool {
    let calls: &[&str] = match cwe_mask {
        eval::CWE_MASK_LDAPI => &["search", "lookup", "list", "bind", "getAttributes"],
        eval::CWE_MASK_REDIRECT => &["sendRedirect", "redirect:", "Location", "RedirectView"],
        _ => return false,
    };
    let mut checked = false;
    let lines = source.lines().enumerate().skip(first as usize - 1);
    for (index, text) in lines.take((last - first + 1) as usize) {
        let line = index as u64 + 1;
        // The comment of a call is not the call.
        let code = text.trim_start();
        if code.starts_with("/*") || code.starts_with('*') || code.starts_with("//") {
            continue;
        }
        let is_call = calls.iter().any(|call| {
            text.match_indices(call).any(|(at, _)| {
                !call.starts_with(|c: char| c.is_ascii_lowercase())
                    || call.ends_with(':')
                    || text[..at].ends_with('.')
                        && text[at + call.len()..].starts_with('(')
                        && !text[at + call.len()..].starts_with("()")
            })
        });
        if !is_call {
            continue;
        }
        if !all_sink_args_on_line_safe(analysis, line, cwe_mask)
            || !has_single_statement(path, source, line)
        {
            return false;
        }
        checked = true;
    }
    checked
}

/// For a Java finding that spans several lines: every statement in it must either hold sinks with
/// only safe arguments, or make no call that takes an argument. Two statements on one line are
/// not told apart, so they keep the finding.
fn all_statements_safe(
    analysis: &MethodAnalysis,
    source: &str,
    first: u64,
    last: u64,
    cwe_mask: u32,
) -> bool {
    if cwe_mask == 0 || last - first > 30 {
        return false;
    }
    // First and last line of each statement, and whether it passes an argument to a call.
    let mut statements: Vec<(u64, u64, bool)> = Vec::new();
    let mut open: Option<(u64, u64, bool)> = None;
    let lines = source
        .lines()
        .enumerate()
        .skip(first as usize - 1)
        .take((last - first + 1) as usize);
    for (index, text) in lines {
        let line = index as u64 + 1;
        let mut quote = None;
        let mut after_paren = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if let Some(q) = quote {
                if c == '\\' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '/' if chars.peek() == Some(&'/') => break,
                '/' if chars.peek() == Some(&'*') => return false,
                ';' => {
                    statements.extend(open.take());
                    after_paren = false;
                    continue;
                }
                c if c.is_whitespace() => continue,
                _ => {}
            }
            let statement = open.get_or_insert((line, line, false));
            statement.1 = line;
            statement.2 |= after_paren && c != ')';
            after_paren = c == '(';
            if matches!(c, '"' | '\'') {
                quote = Some(c);
            }
        }
        if quote.is_some() {
            return false;
        }
        // An argument on the next line.
        if let Some(statement) = open.as_mut() {
            statement.2 |= after_paren;
        }
    }
    statements.extend(open);
    if statements.windows(2).any(|pair| pair[0].1 == pair[1].0) {
        return false;
    }
    let mut checked = false;
    for (start, end, has_arguments) in statements {
        let mut has_sink = false;
        for line in start..=end {
            if analysis
                .line_sink_args
                .keys()
                .any(|&(sink, mask)| sink == line && (mask & cwe_mask) != 0)
            {
                has_sink = true;
                if !all_sink_args_on_line_safe(analysis, line, cwe_mask) {
                    return false;
                }
            }
        }
        if !has_sink && has_arguments {
            return false;
        }
        checked |= has_sink;
    }
    checked
}

fn refute_static_opengrep_fp(
    finding: &Finding,
    line: u64,
    root: &Path,
    sources: &mut HashMap<String, String>,
) -> Option<&'static str> {
    let is_timer_eval = finding.rule.contains("detect-eval-with-expression");
    let is_py_chmod =
        finding.path.ends_with(".py") && finding.rule.contains("insecure-file-permissions");
    if !is_timer_eval && !is_py_chmod {
        return None;
    }
    let source = sources
        .entry(finding.path.clone())
        .or_insert_with(|| std::fs::read_to_string(root.join(&finding.path)).unwrap_or_default());
    let text = source.lines().nth(line.saturating_sub(1) as usize)?.trim();
    if is_timer_eval {
        if text.contains("eval(") || text.contains("Function(") {
            return None;
        }
        for needle in ["setTimeout(", "setInterval("] {
            if let Some(pos) = text.find(needle) {
                let after = text[pos + needle.len()..].trim_start();
                let is_fn_literal = after.starts_with("function")
                    || after.starts_with("async ")
                    || after.starts_with("async(")
                    || (after.starts_with('(')
                        && after
                            .find("=>")
                            .is_some_and(|arrow| !after[..arrow].contains(['"', '\'', '`'])));
                if is_fn_literal {
                    return Some(
                        "Otto's code check: timer receives a function callback, not evaluated code.",
                    );
                }
            }
        }
        return None;
    }
    if is_py_chmod {
        let pos = text.find("chmod(")?;
        let args = text[pos + "chmod(".len()..].split(')').next()?;
        let mode_str = args.split(',').nth(1)?.trim();
        let mode = if let Some(oct) = mode_str
            .strip_prefix("0o")
            .or_else(|| mode_str.strip_prefix("0O"))
        {
            u32::from_str_radix(oct, 8).ok()?
        } else {
            mode_str.parse::<u32>().ok()?
        };
        // Owner-only permissions (`0o700`, `0o600`, `0o500`, `0o400`, etc.) grant zero group/world access.
        if (mode & 0o077) == 0 {
            return Some(
                "Otto's code check: file mode restricts access to owner only (no group or world bits).",
            );
        }
    }
    None
}

fn is_refutable_finding(f: &Finding) -> bool {
    f.check == Check::Sast
        && f.engine == "opengrep"
        && (f.relevance != Some(FindingRelevance::LowConfidence) || f.mitigation_reason.is_none())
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
        // Worth fixing, but on their own they rarely lead to a break-in.
        "CWE-117" | "CWE-200" | "CWE-799" => Severity::Low,
        _ => Severity::Medium,
    }
}

fn fix_for_cwe(cwe: &str) -> &'static str {
    match cwe {
        "CWE-117" => "Remove line breaks and control characters from the value before logging it, or log it as a structured field.",
        "CWE-134" => "Use a fixed format string and pass the untrusted text as an argument.",
        "CWE-798" => "Load the password from a secret store or generate one per installation; do not keep it in the source.",
        "CWE-321" => "Load the key from a secret store or generate one per installation; do not keep it in the source.",
        "CWE-532" => "Do not log the password; log only that it was set or changed.",
        "CWE-400" => "Set ReadHeaderTimeout on the server, and a limit for the size of what it reads.",
        "CWE-208" => "Store a salted password hash and check it with bcrypt or argon2; compare other secrets with a constant-time function.",
        "CWE-200" => "Call app.disable('x-powered-by') right after the app is made, or use helmet before all routes.",
        "CWE-209" => "Log the error on the server and send the client a fixed message.",
        "CWE-329" => "Make a new IV with crypto.randomBytes for every message and store it next to the encrypted text.",
        "CWE-353" => "Use aes-256-gcm and check its tag, or add an HMAC over the IV and the encrypted text and check it first.",
        "CWE-799" => "Add a rate limiter to the route, or one for the whole app.",
        "CWE-770" => "Limit the depth and the cost of a query, for example with a validation rule.",
        "CWE-352" => "Leave CSRF protection on, or check a token that only this site's pages know on every change.",
        "CWE-942" => "List the websites that may send requests with cookies, or leave AllowCredentials out.",
        "CWE-614" => "Set the Secure flag so that the cookie is only sent over HTTPS.",
        "CWE-1004" => "Set the HttpOnly flag so that page scripts cannot read the cookie.",
        "CWE-328" | "CWE-327" => "Use SHA-256 or stronger cryptographic primitives (or pass usedforsecurity=False for non-security checksums).",
        "CWE-22" => "Canonicalize the resolved path and verify it stays within an explicit base directory before filesystem access.",
        "CWE-89" | "CWE-943" => "Use parameterized queries or structured query builders instead of concatenating untrusted input.",
        "CWE-78" => "Avoid invoking a shell with untrusted input; pass arguments directly as an array and validate against an allowlist.",
        "CWE-79" => "Encode or sanitize untrusted data for the target HTML/DOM context before rendering.",
        "CWE-119" | "CWE-787" => "Avoid unsafe std::mem::transmute and unchecked raw pointer operations on untrusted input; use safe checked conversions with explicit length validation.",
        "CWE-295" | "CWE-297" => "Enable TLS certificate and hostname verification instead of disabling certificate checks.",
        "CWE-338" => "Use a cryptographic random generator, such as RandomNumberGenerator, for values that must not be guessed.",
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
fn all_sink_args_on_line_safe(analysis: &MethodAnalysis, line: u64, cwe_mask: u32) -> bool {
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
    // A password in the source needs no input, and network messages are read by many classes.
    let has = |names: &[&str]| names.iter().any(|name| src.contains(name));
    if has(&[
        "KeyStore",
        "KeyManagerFactory",
        "PBEKeySpec",
        "DriverManager",
        "PasswordAuthentication",
        "UsernamePasswordCredentials",
        "PasswordEncoder",
    ]) || (src.contains("setPassword(") && has(&["DataSource", "HikariConfig"]))
        || (has(&["ormat", "printf"]) && has(&["netty.", "DatagramPacket", "Socket"]))
    {
        return true;
    }
    let has_sink = src.contains("MessageDigest")
        || src.contains("setAttribute")
        || src.contains("putValue")
        || src.contains("Paths.get")
        || src.contains("Path.of")
        || src.contains("Files.")
        || src.contains("new File")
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
        || src.contains("addBatch")
        || src.contains("ormat")
        || src.contains("printf");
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

fn might_contain_java_entrypoint(src: &str) -> bool {
    const TOKENS: &[&str] = &[
        "@RestController",
        "@Controller",
        "@GetMapping",
        "@PostMapping",
        "@PutMapping",
        "@DeleteMapping",
        "@PatchMapping",
        "@RequestMapping",
        "@RequestParam",
        "@PathVariable",
        "@RequestBody",
        "@RequestHeader",
        "@QueryParam",
        "@PathParam",
        "@FormParam",
        "@HeaderParam",
        "@Path(",
        "@GET",
        "@POST",
        "HttpServletRequest",
        "ServerRequest",
        "RoutingContext",
    ];
    TOKENS.iter().any(|t| src.contains(t))
}

fn is_cancelled(cancel: Option<&CancellationToken>) -> bool {
    cancel.is_some_and(CancellationToken::is_cancelled)
}

fn analyze_chunk(
    root: &Path,
    chunk: &[String],
    (project, go, py_called): (
        &ProjectIndex,
        &Arc<go_calls::GoProject>,
        Option<&python::PyCalledSinks>,
    ),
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
            let allow_cross = project.classes.len() > 1 && might_contain_java_entrypoint(&src);
            if prefilter && !might_contain_target_sink(&src) && !allow_cross {
                None
            } else {
                analyze_java_source(&src, project, only_lines)
            }
        } else if rel.ends_with(".py") {
            let allow_cross = py_called.is_some() && python::might_contain_py_entrypoint(&src);
            if prefilter && !python::might_contain_py_sink(&src) && !allow_cross {
                None
            } else {
                python::analyze_python_source_in(&src, root, rel, only_lines, prefilter, py_called)
            }
        } else if let Some(lang) = PolyLang::from_path(rel) {
            if prefilter && !lang.might_contain_sink(&src) {
                None
            } else {
                let home = (lang == PolyLang::Go).then(|| go_calls::GoHome::new(go, rel, &src));
                polyglot::analyze_poly_in(lang, &src, only_lines, prefilter, home)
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
    project: (
        &ProjectIndex,
        &Arc<go_calls::GoProject>,
        Option<&python::PyCalledSinks>,
    ),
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
    // Each worker takes the next file, so a few slow files don't hold up a fixed share of the rest.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let next = &next;
    let work = move || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(rel) = rel_paths.get(at..=at) else {
                return done;
            };
            let analyzed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                analyze_chunk(root, rel, project, prefilter, flagged_lines, cancel)
            }));
            match analyzed {
                Ok(part) => done.extend(part.into_iter().map(|file| (at, file))),
                Err(_) => tracing::warn!(
                    path = %rel[0],
                    "verifier panicked; keeping Stage-1 findings for the file"
                ),
            }
        }
    };
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for idx in 0..workers {
            // Fail safe: without its large stack no worker runs, and all Stage-1 findings are kept.
            match std::thread::Builder::new()
                .name(format!("otto-sec-verify-{idx}"))
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, work)
            {
                Ok(handle) => handles.push(handle),
                Err(err) => tracing::warn!(error = %err, "verifier worker spawn failed"),
            }
        }
        let mut all: Vec<_> = handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect();
        all.sort_by_key(|(at, _)| *at);
        all.into_iter().map(|(_, file)| file).collect()
    })
}

fn analyze_java_source(
    source: &str,
    project: &ProjectIndex,
    only_lines: Option<&HashSet<u64>>,
) -> Option<FileMethodAnalyses> {
    let tree = parse_java(source)?;
    let constants = eval::ConstantCache::default();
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
                // The source can be in one method and the sink in another, so the file is the
                // smallest unit that can be skipped.
                None => true,
            };
            if should_analyze {
                let evaluator = MethodEvaluator::new(source, &tree, project, 0).sharing(&constants);
                let (analysis, _, _) = evaluator.analyze_method(node, Env::default());
                results.push((node, (start, end), analysis));
            }
        }
        let mut cursor = node.walk();
        for ch in node.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    eval::share_private_values(source, &tree, project, &mut results);
    Some(
        results
            .into_iter()
            .map(|(_, span, analysis)| (span, analysis))
            .collect(),
    )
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
                .is_none_or(|name| !is_base_excluded_dir(entry.path(), name))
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
    precollected_files: Option<&[String]>,
    exclude_set: Option<&GlobSet>,
    cancel: Option<&CancellationToken>,
) -> Vec<(String, PathBuf)> {
    if let Some(candidate_list) = selected_files.or(precollected_files) {
        let mut files = Vec::new();
        for raw in candidate_list {
            if is_cancelled(cancel) {
                break;
            }
            let rel_str = raw.trim_start_matches('/').replace('\\', "/");
            if !is_supported_source_path(&rel_str)
                || crate::audit_notes::is_test_file(&rel_str)
                || rel_str.ends_with("_test.go")
            {
                continue;
            }
            let rel_path = Path::new(&rel_str);
            if path_has_base_excluded_dir(rel_path)
                || rel_path.components().any(|c| {
                    c.as_os_str()
                        .to_str()
                        .is_some_and(|name| EXTRA_PRUNED_BUILD_DIRS.contains(&name))
                })
            {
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
                !is_base_excluded_dir(entry.path(), name)
                    && !EXTRA_PRUNED_BUILD_DIRS.contains(&name)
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
            if is_supported_source_path(&rel_str)
                && !crate::audit_notes::is_test_file(&rel_str)
                && !rel_str.ends_with("_test.go")
            {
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
mod tests;
