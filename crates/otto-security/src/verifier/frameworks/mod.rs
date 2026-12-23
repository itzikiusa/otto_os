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
    /// Check every argument from `idx` on (e.g. `fmt.Fprintf(w, …)`, where `w` is no data).
    From(usize),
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
    pub(crate) mask: u32,
    pub(crate) rule_id: &'static str,
    pub(crate) message: &'static str,
    pub(crate) scope: SinkArgScope,
}

impl FrameworkSinkHit {
    /// Whether any relevant argument carries input that is dangerous for this sink.
    pub(crate) fn is_tainted(&self, relevant: &[AbstractValue]) -> bool {
        let mask = if self.cwe == "CWE-918" {
            super::eval::CWE_MASK_SSRF
        } else {
            self.mask
        };
        relevant.iter().any(|v| v.is_tainted_for(mask))
    }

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
            SinkArgScope::From(n) => args.iter().skip(n).cloned().collect(),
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

/// Build an Aho-Corasick automaton for a static language token table (used
/// inside each language module's own `OnceLock<AhoCorasick>` so parallel
/// verifier threads never contend on a shared cache lock).
pub(crate) fn build_ac(needles: &'static [&'static str]) -> aho_corasick::AhoCorasick {
    aho_corasick::AhoCorasick::new(needles).expect("static framework sink tokens build")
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

/// Programs that run code or other programs named in their arguments.
const ARG_EXECUTORS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "cmd",
    "powershell",
    "pwsh",
    "node",
    "deno",
    "bun",
    "npx",
    "npm",
    "python",
    "python3",
    "perl",
    "ruby",
    "php",
    "env",
    "xargs",
    "sudo",
    "ssh",
    "git",
    "find",
    "tar",
    "docker",
    "kubectl",
    "awk",
    "sed",
    "rsync",
    "nohup",
    "timeout",
];

/// The text of a plain string literal, or `None` for anything built from other values.
pub(crate) fn literal_text(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let quote = raw
        .chars()
        .next()
        .filter(|q| matches!(q, '"' | '\'' | '`'))?;
    let mut out = String::new();
    let mut chars = raw[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if quote != '`' => out.push(chars.next()?),
            _ if c == quote => {
                return (chars.as_str().is_empty() && !(quote == '`' && out.contains("${")))
                    .then_some(out)
            }
            _ => out.push(c),
        }
    }
    None
}

/// `["-c", "wc -l \"$1\"", "sh", x]`: the script is fixed and only reads `x` as a parameter.
/// `args` are the shell's arguments, `None` where one is not a literal.
pub(crate) fn is_fixed_shell_script(args: &[Option<String>]) -> bool {
    let mut saw_c = false;
    for arg in args {
        let Some(arg) = arg else { return false };
        if arg.starts_with('-') {
            saw_c |= !arg.starts_with("--") && arg.contains('c');
        } else if saw_c {
            let words = || arg.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            let runs_text = words().any(|w| {
                matches!(w, "eval" | "exec" | "source" | "command" | "xargs" | "trap")
                    || ARG_EXECUTORS.contains(&w)
            });
            let runs_parameter = arg.split([';', '|', '&', '\n', '(', '`']).any(|part| {
                let mut part = part.trim_start();
                for keyword in ["do ", "then ", "else ", "if ", "while ", "! "] {
                    part = part.strip_prefix(keyword).unwrap_or(part).trim_start();
                }
                part.trim_start_matches('"').starts_with('$')
            });
            return !runs_text && !runs_parameter;
        } else {
            return false;
        }
    }
    false
}

/// `["convert", x]` or `["/usr/bin/env", "convert", x]`: a known program that does not run its
/// arguments, started without a shell.
pub(crate) fn is_fixed_program(items: &[AbstractValue]) -> bool {
    let mut items = items.iter().peekable();
    while let Some(AbstractValue::ConstStr(program)) = items.next() {
        let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
        if !matches!(name, "env" | "env.exe" | "timeout" | "nice" | "nohup") {
            return !runs_its_arguments(program);
        }
        while items.next_if(|next| {
            matches!(next, AbstractValue::ConstStr(s)
                if s.starts_with('-') || s.contains('=') || s.starts_with(|c: char| c.is_ascii_digit()))
        }).is_some() {}
    }
    false
}

/// Whether `program` treats its arguments as code or commands.
pub(crate) fn runs_its_arguments(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.is_empty() || ARG_EXECUTORS.contains(&name) || name.contains(char::is_whitespace)
}
