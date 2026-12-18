//! Declarative, zero-AI framework knowledge catalogs for Otto's Stage-2 static verifier.
//!
//! Each language module models 20+ widely used frameworks, ORMs, database drivers, template
//! engines, and HTTP clients (ordered from most popular to niche) with:
//! - Untrusted input sources (annotated parameters, request accessors, extractors)
//! - Security sinks (with exact CWE bitmask, checked argument subset, and safe/parameterized
//!   exemptions so safe APIs are never falsely flagged)
//! - CWE-typed sanitizers (an HTML escaper never refutes SQLi/CMDi/Path)
//! - Fast prefilter tokens for `might_contain_sink`
//!
//! Soundness contract:
//! - Every module is pure deterministic Rust with zero network, zero I/O, and zero AI.
//! - Unknown or unmodeled APIs return `None` (never `Clean`), preserving opt-in soundness.
//! - Parameterized database APIs check ONLY the SQL template argument (never bound values),
//!   and auto-escaping template/JSON response builders are explicitly exempted from XSS.

pub(crate) mod c_cpp;
pub(crate) mod csharp;
pub(crate) mod go;
pub(crate) mod java;
pub(crate) mod js_ts;
pub(crate) mod python;
pub(crate) mod rust;
pub(crate) mod svelte;
pub(crate) mod zig;

use serde::Serialize;

use super::eval::AbstractValue;
use super::VERIFIER_VERSION;

/// Programmatic coverage summary for a single verifier framework catalog.
#[derive(Debug, Clone, Serialize)]
pub struct LanguageCatalogSummary {
    pub language: &'static str,
    pub module: &'static str,
    pub count: usize,
    pub frameworks: &'static [&'static str],
}

/// Programmatic, zero-hardcoding coverage summary across all Stage-2 verifier framework catalogs.
#[derive(Debug, Clone, Serialize)]
pub struct FrameworkCatalogSummary {
    pub verifier_version: &'static str,
    pub total_frameworks: usize,
    pub c_frameworks: usize,
    pub cpp_frameworks: usize,
    pub languages: Vec<LanguageCatalogSummary>,
}

/// Returns the exact programmatic framework catalog counts across all 9 IDE languages
/// (including separate `C` and `C++` counts derived directly from each module's active
/// `CATALOG_FRAMEWORKS` list).
pub fn framework_catalog_summary() -> FrameworkCatalogSummary {
    let languages = vec![
        LanguageCatalogSummary {
            language: "Java",
            module: "frameworks/java",
            count: java::CATALOG_FRAMEWORKS.len(),
            frameworks: java::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "Python",
            module: "frameworks/python",
            count: python::CATALOG_FRAMEWORKS.len(),
            frameworks: python::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "JS/TS",
            module: "frameworks/js_ts",
            count: js_ts::CATALOG_FRAMEWORKS.len(),
            frameworks: js_ts::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "Svelte",
            module: "frameworks/svelte",
            count: svelte::CATALOG_FRAMEWORKS.len(),
            frameworks: svelte::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "Go",
            module: "frameworks/go",
            count: go::CATALOG_FRAMEWORKS.len(),
            frameworks: go::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "Rust",
            module: "frameworks/rust",
            count: rust::CATALOG_FRAMEWORKS.len(),
            frameworks: rust::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "C#",
            module: "frameworks/csharp",
            count: csharp::CATALOG_FRAMEWORKS.len(),
            frameworks: csharp::CATALOG_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "C",
            module: "frameworks/c_cpp",
            count: c_cpp::CATALOG_C_FRAMEWORKS.len(),
            frameworks: c_cpp::CATALOG_C_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "C++",
            module: "frameworks/c_cpp",
            count: c_cpp::CATALOG_CPP_FRAMEWORKS.len(),
            frameworks: c_cpp::CATALOG_CPP_FRAMEWORKS,
        },
        LanguageCatalogSummary {
            language: "Zig",
            module: "frameworks/zig",
            count: zig::CATALOG_FRAMEWORKS.len(),
            frameworks: zig::CATALOG_FRAMEWORKS,
        },
    ];
    let total_frameworks = languages.iter().map(|l| l.count).sum();
    FrameworkCatalogSummary {
        verifier_version: VERIFIER_VERSION,
        total_frameworks,
        c_frameworks: c_cpp::CATALOG_C_FRAMEWORKS.len(),
        cpp_frameworks: c_cpp::CATALOG_CPP_FRAMEWORKS.len(),
        languages,
    }
}

/// Describes which evaluated arguments of a framework sink call must be checked for taint
/// (and recorded for exact-line Stage-2 refutation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkArgScope {
    /// Check only positional argument at `idx` (e.g. SQL query string at arg 0, ignoring bound params).
    Index(usize),
    /// Check all positional arguments (e.g. `ProcessBuilder`, `exec.Command`).
    All,
    /// Check positional arguments up to `max` (e.g. LDAP search base + filter = `FirstN(2)`).
    FirstN(usize),
    /// Check the last positional argument (e.g. Express `res.redirect(302, url)`).
    Last,
    /// Check the receiver expression (e.g. `Path.read_text()`, `url.openConnection()`).
    Receiver,
    /// Configuration/algorithm sink that fires unconditionally when matched (e.g. weak MD5/SHA-1,
    /// unsafe deserialization `enableDefaultTyping`), never refuted by dataflow checks.
    Unconditional,
}

/// A matched framework security sink with exact CWE metadata and argument checking scope.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameworkSinkHit {
    pub(crate) cwe: &'static str,
    pub(crate) mask: u16,
    pub(crate) rule_id: &'static str,
    pub(crate) message: &'static str,
    pub(crate) scope: SinkArgScope,
}

impl FrameworkSinkHit {
    /// Extracts the slice/vec of argument values relevant to this sink.
    pub(crate) fn relevant_args(
        &self,
        recv: Option<&AbstractValue>,
        args: &[AbstractValue],
    ) -> Vec<AbstractValue> {
        match self.scope {
            SinkArgScope::Index(i) => args.get(i).cloned().into_iter().collect(),
            SinkArgScope::All => args.to_vec(),
            SinkArgScope::FirstN(n) => args.iter().take(n).cloned().collect(),
            SinkArgScope::Last => args.last().cloned().into_iter().collect(),
            SinkArgScope::Receiver => recv.cloned().into_iter().collect(),
            SinkArgScope::Unconditional => Vec::new(),
        }
    }
}

/// Helper: returns true if `haystack` contains any token in `needles`.
#[inline]
pub(crate) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Cached Aho-Corasick automaton keyed by `('static slice ptr, len)` so large
/// language sink tables (118–463 tokens) scan in one O(N) linear pass instead
/// of K separate `str::contains` scans. Returns `&'static AhoCorasick` to avoid
/// per-file `Arc::clone` atomic traffic across parallel scanner threads.
pub(crate) fn cached_ac(needles: &'static [&'static str]) -> &'static aho_corasick::AhoCorasick {
    use std::collections::HashMap;
    use std::sync::{OnceLock, RwLock};
    type AcCache = HashMap<(usize, usize), &'static aho_corasick::AhoCorasick>;
    static CACHE: OnceLock<RwLock<AcCache>> = OnceLock::new();
    let map = CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let key = (needles.as_ptr() as usize, needles.len());
    if let Ok(guard) = map.read() {
        if let Some(&ac) = guard.get(&key) {
            return ac;
        }
    }
    let built: &'static aho_corasick::AhoCorasick = Box::leak(Box::new(
        aho_corasick::AhoCorasick::new(needles).expect("static framework sink tokens build"),
    ));
    if let Ok(mut guard) = map.write() {
        return guard.entry(key).or_insert(built);
    }
    built
}

/// O(N) single-pass multi-pattern check over a `'static` token table.
#[inline]
pub(crate) fn contains_any_static(haystack: &str, needles: &'static [&'static str]) -> bool {
    cached_ac(needles).is_match(haystack)
}

/// Collect sorted, deduplicated 1-based line numbers in `source` containing any
/// token in `needles` in ONE O(N) Aho-Corasick pass over `source`.
pub(crate) fn sink_lines_for_ac(source: &str, ac: &aho_corasick::AhoCorasick) -> Vec<u64> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut cursor = 0usize;
    let mut line_no = 1u64;
    let mut last_pushed = 0u64;
    for m in ac.find_iter(source) {
        let start = m.start();
        if start > cursor {
            line_no += memchr::memchr_iter(b'\n', &bytes[cursor..start]).count() as u64;
            cursor = start;
        }
        if line_no != last_pushed {
            lines.push(line_no);
            last_pushed = line_no;
        }
    }
    lines
}

/// Collect sorted, deduplicated 1-based line numbers containing any sink token
/// for a polyglot language in one O(N) Aho-Corasick pass where possible.
pub(crate) fn poly_sink_lines(lang: super::polyglot::PolyLang, src: &str) -> Vec<u64> {
    use super::polyglot::PolyLang;
    match lang {
        PolyLang::Go => go::go_sink_lines(src),
        PolyLang::Rust => rust::rust_sink_lines(src),
        PolyLang::CSharp => csharp::cs_sink_lines(src),
        PolyLang::C => c_cpp::c_sink_lines(src),
        PolyLang::Cpp => {
            let mut lines = c_cpp::c_sink_lines(src);
            if src.contains("<<") {
                for (idx, line) in src.lines().enumerate() {
                    if line.contains("<<")
                        && (line.contains(".once")
                            || line.contains(".prepare")
                            || line.contains("soci"))
                    {
                        lines.push(idx as u64 + 1);
                    }
                }
                lines.sort_unstable();
                lines.dedup();
            }
            lines
        }
        PolyLang::JavaScript | PolyLang::TypeScript | PolyLang::Tsx
            if !(src.contains("<script")
                || src.contains("{@html")
                || src.contains("svelte")
                || src.contains("$app/")) =>
        {
            js_ts::jsts_sink_lines(src)
        }
        _ => src
            .lines()
            .enumerate()
            .filter_map(|(idx, line)| lang.might_contain_sink(line).then_some(idx as u64 + 1))
            .collect(),
    }
}
