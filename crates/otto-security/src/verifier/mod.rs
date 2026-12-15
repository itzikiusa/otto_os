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

pub(crate) mod eval;
pub(crate) mod polyglot;
pub(crate) mod python;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::{Check, Finding, FindingRelevance, Severity};

use self::eval::{cwe_to_mask, parse_java, Env, MethodAnalysis, MethodEvaluator, ProjectIndex};
use self::polyglot::PolyLang;

const MAX_SOURCE_BYTES: u64 = 256 * 1024;

/// Injection / dataflow CWEs eligible for Stage-2 deterministic taint refutation.
/// Static crypto/PRNG/cookie configuration findings (CWE-326/327/328/330/614) are never
/// refuted by dataflow argument checks.
const DATAFLOW_CWES: &[&str] = &[
    "CWE-22", "CWE-23", "CWE-36", "CWE-78", "CWE-79", "CWE-80", "CWE-81", "CWE-83", "CWE-89",
    "CWE-90", "CWE-94", "CWE-95", "CWE-113", "CWE-120", "CWE-501", "CWE-502", "CWE-601", "CWE-611",
    "CWE-643", "CWE-918",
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
    let started = std::time::Instant::now();
    let mut stats = VerificationStats::default();

    // Collect supported files once when augmenting, or only inspect flagged files when refuting.
    let all_supported_files = if augment {
        collect_supported_files(root)
    } else {
        Vec::new()
    };

    let has_java = findings.iter().any(|f| f.path.ends_with(".java"))
        || all_supported_files
            .iter()
            .any(|(rel, _)| rel.ends_with(".java"));
    let project = if has_java {
        build_project_index(root)
    } else {
        ProjectIndex::new(HashMap::new(), HashMap::new(), HashMap::new())
    };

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

    let lines_filter = if augment {
        None
    } else {
        Some(&flagged_lines_by_file)
    };
    let part_a_results =
        analyze_files_parallel(root, &flagged_files, &project, false, lines_filter);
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
        // Check 1b: If this is a CWE-22 finding on a `new File(...)` declaration whose variable
        // is validated by a canonical/normalized `startsWith` or `..` guard in the same method,
        // it is a guarded path check rather than an unvalidated traversal.
        if (finding_mask & eval::CWE_MASK_PATH) != 0 {
            let guarded_decl = [line, line.saturating_sub(1), line + 1]
                .into_iter()
                .filter_map(|l| analysis.file_decl_lines.get(&l))
                .any(|var| analysis.path_guarded_vars.contains(var));
            if guarded_decl {
                stats.refuted_safe_args += 1;
                continue;
            }
        }
        // Check 2: If a sink observation in our interpreter ALSO flagged this line + CWE, keep it!
        let confirmed_by_sink = analysis
            .detected_sinks
            .iter()
            .any(|s| s.line.abs_diff(line) <= 2 && finding.cwe_ids.iter().any(|c| c == s.cwe));
        if confirmed_by_sink {
            kept.push(finding);
            continue;
        }
        // Check 3: Did all sink-relevant evaluated arguments prove safe for this finding's CWE?
        let args_opt = sink_args_near_line(analysis, line, finding_mask)
            .or_else(|| call_args_near_line(analysis, line));
        if let Some(args) = args_opt {
            if !args.is_empty() && args.iter().all(|v| v.is_provably_safe_for(finding_mask)) {
                stats.refuted_safe_args += 1;
                continue;
            }
        }
        kept.push(finding);
    }
    *findings = kept;

    // Part B: Deterministic recall augmentation on supported source files in `root` (parallelized).
    if augment {
        let unanalyzed: Vec<String> = all_supported_files
            .iter()
            .filter(|(rel, _)| !file_analyses.contains_key(rel))
            .map(|(rel, _)| rel.clone())
            .collect();
        let part_b_results = analyze_files_parallel(root, &unanalyzed, &project, true, None);
        for (rel_path, methods) in part_b_results {
            stats.files_verified += 1;
            stats.methods_analyzed += methods.len();
            file_analyses.insert(rel_path, methods);
        }
        let root_str = root.to_string_lossy().into_owned();
        for (rel_path, _) in all_supported_files {
            let Some(methods) = file_analyses.get(&rel_path) else {
                continue;
            };
            for ((m_start, m_end), analysis) in methods {
                for sink in &analysis.detected_sinks {
                    if sink.cwe == "CWE-22"
                        && analysis
                            .file_decl_lines
                            .get(&sink.line)
                            .is_some_and(|var| analysis.path_guarded_vars.contains(var))
                    {
                        continue;
                    }
                    // Deduplicate against existing findings in the same enclosing method + CWE.
                    let already_present = findings.iter().any(|existing| {
                        existing.path == rel_path
                            && existing.relevance != Some(FindingRelevance::LowConfidence)
                            && existing.cwe_ids.iter().any(|c| c == sink.cwe)
                            && existing.line.is_some_and(|l| l >= *m_start && l <= *m_end)
                    });
                    if already_present {
                        continue;
                    }
                    let identity = format!(
                        "otto-verifier\0{root_str}\0{rel_path}\0{}\0{}",
                        sink.rule_id, sink.line
                    );
                    findings.push(Finding {
                        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                        engine: "otto-verifier".into(),
                        check: Check::Sast,
                        severity: Severity::High,
                        root: root_str.clone(),
                        path: rel_path.clone(),
                        line: Some(sink.line),
                        end_line: Some(sink.line),
                        sarif_source: None,
                        rule: sink.rule_id.into(),
                        title: sink.message.into(),
                        description: sink.message.into(),
                        fix: "Validate, sanitize, or parameterize untrusted input before passing it to sensitive APIs, and use SHA-256 or stronger hash algorithms.".into(),
                        cve_ids: Vec::new(),
                        cwe_ids: vec![sink.cwe.into()],
                        package_name: None,
                        installed_version: None,
                        fixed_version: None,
                        references: Vec::new(),
                        original_severity: None,
                        relevance: None,
                        mitigation_reason: None,
                        reachability: None,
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

fn sink_args_near_line(
    analysis: &MethodAnalysis,
    line: u64,
    cwe_mask: u16,
) -> Option<&[eval::AbstractValue]> {
    if cwe_mask == 0 {
        return None;
    }
    for l in [
        line,
        line.saturating_sub(1),
        line + 1,
        line.saturating_sub(2),
        line + 2,
    ] {
        for (&(sl, sm), args) in &analysis.line_sink_args {
            if sl == l && (sm & cwe_mask) != 0 {
                return Some(args.as_slice());
            }
        }
    }
    None
}

fn call_args_near_line(analysis: &MethodAnalysis, line: u64) -> Option<&[eval::AbstractValue]> {
    if let Some(args) = analysis.line_call_args.get(&line) {
        return Some(args.as_slice());
    }
    if line > 1 {
        if let Some(args) = analysis.line_call_args.get(&(line - 1)) {
            return Some(args.as_slice());
        }
    }
    if let Some(args) = analysis.line_call_args.get(&(line + 1)) {
        return Some(args.as_slice());
    }
    None
}

fn might_contain_target_sink(src: &str) -> bool {
    let has_sink = src.contains("MessageDigest")
        || src.contains("setAttribute")
        || src.contains("putValue")
        || src.contains("Paths.get")
        || src.contains("Path.of")
        || src.contains("Files.newInputStream")
        || src.contains("getWriter")
        || src.contains("sendError")
        || src.contains("sendRedirect")
        || src.contains("addHeader")
        || src.contains("setHeader")
        || src.contains("addCookie")
        || src.contains("Runtime.getRuntime")
        || src.contains("ProcessBuilder")
        || src.contains("DirContext")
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

fn analyze_files_parallel(
    root: &Path,
    rel_paths: &[String],
    project: &ProjectIndex,
    prefilter: bool,
    flagged_lines: Option<&HashMap<String, HashSet<u64>>>,
) -> Vec<(String, FileMethodAnalyses)> {
    if rel_paths.is_empty() {
        return Vec::new();
    }
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(8)
        .min(rel_paths.len());
    let chunk_size = rel_paths.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = rel_paths
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    let mut local = Vec::new();
                    for rel in chunk {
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
                })
            })
            .collect();
        let mut all = Vec::new();
        for handle in handles {
            if let Ok(mut part) = handle.join() {
                all.append(&mut part);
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
        if node.kind() == "method_declaration" {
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

fn build_project_index(root: &Path) -> ProjectIndex {
    let mut classes = HashMap::new();
    let mut interface_impls: HashMap<String, Vec<String>> = HashMap::new();
    let mut properties = HashMap::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !BASE_EXCLUDED_DIRS.contains(&name))
        });

    for entry in builder.build().flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        match path.extension().and_then(|e| e.to_str()) {
            Some("java") => {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    classes
                        .entry(stem.to_owned())
                        .or_insert_with(|| path.to_path_buf());
                    // Lightweight CHA header scan for `class X implements Y, Z` (reads only first 2 KB, UTF-8 safe).
                    if let Ok(mut f) = std::fs::File::open(path) {
                        use std::io::Read;
                        let mut buf = [0u8; 2048];
                        if let Ok(n) = f.read(&mut buf) {
                            let head = String::from_utf8_lossy(&buf[..n]);
                            if let Some(idx) = head.find(" implements ") {
                                let after = &head[idx + " implements ".len()..];
                                let list_str = after.split('{').next().unwrap_or("");
                                for iface in list_str.split(',') {
                                    let iface_name = eval::simple_type_name(iface);
                                    if !iface_name.is_empty() {
                                        interface_impls
                                            .entry(iface_name)
                                            .or_default()
                                            .push(stem.to_owned());
                                    }
                                }
                            }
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
    ProjectIndex::new(classes, interface_impls, properties)
}

fn collect_supported_files(root: &Path) -> Vec<(String, PathBuf)> {
    let mut files = Vec::new();
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(false)
        .git_ignore(false)
        .git_global(false)
        .git_exclude(false)
        .filter_entry(|entry| {
            entry
                .file_name()
                .to_str()
                .is_none_or(|name| !BASE_EXCLUDED_DIRS.contains(&name))
        });
    for entry in builder.build().flatten() {
        if !entry.file_type().is_some_and(|ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        if let Ok(rel) = path.strip_prefix(root) {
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
    public void guardedPath(File baseDir, String name) throws Exception {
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
            dummy_finding(dir.path(), "GuardCase.java", 7, "CWE-22"),
            dummy_finding(dir.path(), "GuardCase.java", 11, "CWE-22"),
            dummy_finding(dir.path(), "GuardCase.java", 15, "CWE-113"),
        ];
        let stats = verify_sast_findings(dir.path(), &mut findings, true);
        assert_eq!(stats.refuted_safe_args, 3);
        assert!(findings
            .iter()
            .any(|f| f.cwe_ids.contains(&"CWE-113".into()) && f.line == Some(19)));
        assert!(!findings
            .iter()
            .any(|f| f.line == Some(7) || f.line == Some(11) || f.line == Some(15)));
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
        // Go: path guard safe vs tainted exec.Command
        std::fs::write(
            dir.path().join("main.go"),
            r#"package main
import ("net/http"; "os/exec"; "os"; "strings")
func handle(w http.ResponseWriter, r *http.Request) {
    u := r.FormValue("u")
    exec.Command("sh", "-c", u)
    p := r.FormValue("p")
    if strings.Contains(p, "..") {
        return
    }
    os.ReadFile(p)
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
        // Rust: tainted Command::new
        std::fs::write(
            dir.path().join("cmd.rs"),
            r#"
fn run() {
    let bin = std::env::var("BIN").unwrap();
    std::process::Command::new(bin);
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
        // C: tainted system()
        std::fs::write(
            dir.path().join("tool.c"),
            r#"
#include <stdlib.h>
int main(int argc, char **argv) {
    system(argv[1]);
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
            dummy_finding(dir.path(), "main.go", 10, "CWE-22"),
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
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-703".into())));
        assert!(findings
            .iter()
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-328".into())));
        assert!(!findings
            .iter()
            .any(|f| f.path == "fast.zig" && f.cwe_ids.contains(&"CWE-78".into())));
    }
}
