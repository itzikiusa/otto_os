//! Precompiled definition/implementation line matchers and cursor qualifier
//! extraction for [`super::navigation`].

use std::collections::VecDeque;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use regex::{Regex, RegexBuilder};

fn compile_bounded_regex(pat: &str) -> Option<Regex> {
    RegexBuilder::new(pat)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20)
        .build()
        .ok()
}

const NAV_MATCHER_CACHE_CAP: usize = 128;

type MatcherLru<K, V> = OnceLock<Mutex<VecDeque<(K, Option<V>)>>>;

fn lru_get<K: PartialEq, V: Clone>(cache: &Mutex<VecDeque<(K, V)>>, key: &K) -> Option<V> {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let pos = guard.iter().position(|(k, _)| k == key)?;
    let entry = guard.remove(pos)?;
    let val = entry.1.clone();
    guard.push_back(entry);
    Some(val)
}

fn lru_put<K: PartialEq, V>(cache: &Mutex<VecDeque<(K, V)>>, key: K, val: V) {
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = guard.iter().position(|(k, _)| *k == key) {
        guard.remove(pos);
    } else if guard.len() >= NAV_MATCHER_CACHE_CAP {
        guard.pop_front();
    }
    guard.push_back((key, val));
}

use crate::types::IdeReferenceLocation;

use super::{code_mask_for_line, extract_identifier_at, is_ident_char};

struct CompiledDefMatcherInner {
    lang: String,
    def_re: Regex,
    go_group_re: Option<Regex>,
}

/// Precompiled `(lang, symbol)` regex pair reused across all candidate files and
/// lines during `goto_definition` so `Regex::new` runs once per request rather
/// than once per matching line, and cached across requests in a bounded LRU.
#[derive(Clone)]
pub(crate) struct CompiledDefMatcher {
    inner: Arc<CompiledDefMatcherInner>,
}

impl CompiledDefMatcher {
    pub(crate) fn new(lang: &str, sym: &str) -> Option<Self> {
        static CACHE: MatcherLru<(String, String), CompiledDefMatcher> = OnceLock::new();
        let cache =
            CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(NAV_MATCHER_CACHE_CAP)));
        let key = (lang.to_string(), sym.to_string());
        if let Some(hit) = lru_get(cache, &key) {
            return hit;
        }
        let built = Self::compile(lang, sym);
        lru_put(cache, key, built.clone());
        built
    }

    fn compile(lang: &str, sym: &str) -> Option<Self> {
        let escaped = regex::escape(sym);
        let go_group_re = if lang == "go" {
            compile_bounded_regex(&format!(
                r"^{escaped}(?:\s+[A-Za-z0-9_*.\[\]]+)?\s*(?:=.*)?$"
            ))
        } else {
            None
        };
        let pat = match lang {
            "go" => format!(
                r"^(?:func\s+(?:\([^)]+\)\s*)?{escaped}\s*(?:\[[^\]]*\])?\s*\(|type\s+{escaped}\b|(?:const|var)\s+{escaped}\b|{escaped}\s*:=)"
            ),
            "rust" => format!(
                r"^(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:fn|struct|enum|trait|type|const|static|mod|union)\s+{escaped}\b|^macro_rules!\s*{escaped}\b"
            ),
            "zig" => format!(
                r#"^(?:pub\s+)?(?:export\s+|extern(?:\s+"[^"]*")?\s+|inline\s+|noinline\s+)?fn\s+{escaped}\s*\(|^(?:pub\s+)?(?:threadlocal\s+)?(?:const|var)\s+{escaped}\b"#
            ),
            "c" | "cpp" => format!(
                r"^(?:template\s*<[^>]*>\s*)?(?:class|struct|enum(?:\s+class)?|union|namespace|typedef|using)\s+(?:[A-Z0-9_]+_API\s+)?{escaped}\b|^#define\s+{escaped}\b|^(?:(?:static|inline|virtual|constexpr|extern|const|unsigned|signed)\s+)*[A-Za-z_][A-Za-z0-9_:<>*,&\s]+\b(?:[A-Za-z_][A-Za-z0-9_]*::)*{escaped}\s*\("
            ),
            "python" => {
                format!(r"^(?:async\s+)?(?:def|class)\s+{escaped}\b|^{escaped}\s*(?::[^=]+)?=")
            }
            "java" | "kotlin" => format!(
                r"^(?:(?:public|private|protected|static|final|abstract|synchronized|default|sealed|open|data|internal|override|suspend)\s+)*(?:class|interface|enum|record|object|fun)\s+{escaped}\b|^(?:(?:public|private|protected|static|final|synchronized|abstract|default)\s+)*(?:<[^>]+>\s+)?[A-Za-z0-9_<>,.\[\]?]+\s+{escaped}\s*\(|^(?:(?:public|private|protected|static|final|volatile|transient)\s+)+[A-Za-z0-9_<>,.\[\]?]+\s+{escaped}\s*(?:=|;)"
            ),
            "csharp" => format!(
                r"^(?:(?:public|private|protected|internal|static|abstract|sealed|partial|readonly|ref|file|new)\s+)*(?:class|struct|interface|enum|record(?:\s+struct|\s+class)?|delegate|namespace)\s+{escaped}\b|^(?:(?:public|private|protected|internal|static|async|virtual|override|sealed|abstract|extern|unsafe|new|partial)\s+)*[A-Za-z0-9_<>,.\[\]?\s]+?\s+{escaped}\s*(?:<[^>]+>)?\s*(?:\(|\{{|=>)"
            ),
            "fsharp" => format!(
                r"^(?:module|namespace|type|exception)\s+(?:rec\s+)?(?:private\s+|internal\s+|public\s+)?{escaped}\b|^(?:let|and|member|static\s+member|override|default)\s+(?:rec\s+)?(?:inline\s+)?(?:mutable\s+)?(?:private\s+|internal\s+)?(?:[A-Za-z_][A-Za-z0-9_]*\.)?{escaped}\b"
            ),
            "shell" | "bash" | "sh" | "zsh" => format!(
                r"^(?:function\s+)?{escaped}\s*\(\s*\)|^function\s+{escaped}(?:\s*\{{|\s*$)|^(?:export\s+|readonly\s+|local\s+)?{escaped}="
            ),
            _ => format!(
                r"^(?:export\s+)?(?:default\s+)?(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(?:function\s*\*?|class|interface|type|enum|namespace|const|let|var)\s+{escaped}\b|^(?:(?:public|private|protected|static|readonly|async|get|set)\s+)*{escaped}\s*(?:<[^>]*>)?\s*\("
            ),
        };
        let def_re = compile_bounded_regex(&pat)?;
        Some(Self {
            inner: Arc::new(CompiledDefMatcherInner {
                lang: lang.to_string(),
                def_re,
                go_group_re,
            }),
        })
    }

    pub(crate) fn matches_line(&self, trimmed: &str, in_go_decl_group: bool) -> bool {
        if in_go_decl_group {
            if let Some(ref group_re) = self.inner.go_group_re {
                if group_re.is_match(trimmed) {
                    return true;
                }
            }
        }
        self.inner.def_re.is_match(trimmed)
    }
}

pub(crate) fn find_definitions_in_content(
    path: &str,
    lang: &str,
    content: &str,
    symbol: &str,
) -> Vec<IdeReferenceLocation> {
    let Some(matcher) = CompiledDefMatcher::new(lang, symbol) else {
        return Vec::new();
    };
    find_definitions_with_matcher(path, content, symbol, &matcher)
}

pub(super) fn find_definitions_with_matcher(
    path: &str,
    content: &str,
    symbol: &str,
    matcher: &CompiledDefMatcher,
) -> Vec<IdeReferenceLocation> {
    if symbol.is_empty() || !content.contains(symbol) {
        return Vec::new();
    }
    let lang = matcher.inner.lang.as_str();
    let is_go = lang == "go";
    let mut out = Vec::new();
    let mut in_block = false;
    let mut go_decl_group = false;
    let mut masked_code = String::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip expensive per-line `code_mask_for_line` allocation when not in a block comment,
        // line cannot start a block comment or Go decl group, and line doesn't contain `symbol`.
        if !in_block
            && !line.contains(symbol)
            && !line.contains("/*")
            && !(is_go
                && (go_decl_group || trimmed.starts_with("const") || trimmed.starts_with("var")))
        {
            continue;
        }
        let mask = code_mask_for_line(lang, line, &mut in_block);
        // Go tracks `const (`/`var (` groups on every line; elsewhere a line without
        // the symbol cannot define it, so skip building its masked copy.
        if !is_go && !line.contains(symbol) {
            continue;
        }
        masked_code.clear();
        for (bi, ch) in line.char_indices() {
            masked_code.push(if mask.get(bi).copied().unwrap_or(false) {
                ch
            } else {
                ' '
            });
        }
        let code_head = masked_code.trim();
        if code_head.is_empty() {
            continue;
        }
        if is_go {
            if (code_head.starts_with("const") || code_head.starts_with("var"))
                && code_head.ends_with('(')
            {
                go_decl_group = true;
                continue;
            }
            if go_decl_group && code_head == ")" {
                go_decl_group = false;
                continue;
            }
        }
        if !masked_code.contains(symbol) {
            continue;
        }
        let is_def = matcher.matches_line(code_head, go_decl_group)
            || (code_head.contains(';')
                && code_head
                    .split(';')
                    .map(str::trim)
                    .filter(|stmt| !stmt.is_empty())
                    .any(|stmt| matcher.matches_line(stmt, go_decl_group)));
        if is_def {
            let col = find_symbol_column(line, &mask, symbol).unwrap_or(1);
            out.push(IdeReferenceLocation {
                path: path.to_string(),
                line: (idx + 1) as u32,
                column: col,
                preview: trimmed.to_string(),
            });
        }
    }
    out
}

struct CompiledGoPkgDefMatcherInner {
    top_re: Regex,
    group_re: Regex,
}

/// Precompiled Go package-level declaration matcher reused across all candidate Go files
/// and cached across navigation requests in a bounded LRU.
#[derive(Clone)]
pub(super) struct CompiledGoPkgDefMatcher {
    inner: Arc<CompiledGoPkgDefMatcherInner>,
}

impl CompiledGoPkgDefMatcher {
    pub(super) fn new(symbol: &str, allow_receiver_methods: bool) -> Option<Self> {
        static CACHE: MatcherLru<(String, bool), CompiledGoPkgDefMatcher> = OnceLock::new();
        let cache =
            CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(NAV_MATCHER_CACHE_CAP)));
        let key = (symbol.to_string(), allow_receiver_methods);
        if let Some(hit) = lru_get(cache, &key) {
            return hit;
        }
        let built = Self::compile(symbol, allow_receiver_methods);
        lru_put(cache, key, built.clone());
        built
    }

    fn compile(symbol: &str, allow_receiver_methods: bool) -> Option<Self> {
        let escaped = regex::escape(symbol);
        let fn_pat = if allow_receiver_methods {
            format!(r"^func\s+(?:\([^)]+\)\s*)?{escaped}\s*(?:\[[^\]]*\])?\s*\(")
        } else {
            format!(r"^func\s+{escaped}\s*(?:\[[^\]]*\])?\s*\(")
        };
        let top_pat = format!(
            r"{fn_pat}|^type\s+{escaped}\b|^(?:const|var)\s+(?:[A-Za-z_][A-Za-z0-9_]*\s*,\s*)*{escaped}\b"
        );
        let group_pat = format!(r"^(?:[A-Za-z_][A-Za-z0-9_]*\s*,\s*)*{escaped}(?:\s+|\s*=|$)");
        let (Some(top_re), Some(group_re)) = (
            compile_bounded_regex(&top_pat),
            compile_bounded_regex(&group_pat),
        ) else {
            return None;
        };
        Some(Self {
            inner: Arc::new(CompiledGoPkgDefMatcherInner { top_re, group_re }),
        })
    }
}

/// Find ONLY package-level Go declarations (`brace_depth == 0`: `var`, `const`,
/// `type`, `func`, and grouped `var (...)` / `const (...)` / `type (...)`),
/// NEVER matching function-local `:=` or local variables inside `{ ... }`.
pub(crate) fn find_go_package_level_definitions(
    path: &str,
    content: &str,
    symbol: &str,
    allow_receiver_methods: bool,
) -> Vec<IdeReferenceLocation> {
    if symbol.is_empty() || !content.contains(symbol) {
        return Vec::new();
    }
    let Some(matcher) = CompiledGoPkgDefMatcher::new(symbol, allow_receiver_methods) else {
        return Vec::new();
    };
    find_go_package_level_definitions_with_matcher(path, content, symbol, &matcher)
}

pub(super) fn find_go_package_level_definitions_with_matcher(
    path: &str,
    content: &str,
    symbol: &str,
    matcher: &CompiledGoPkgDefMatcher,
) -> Vec<IdeReferenceLocation> {
    if symbol.is_empty() || !content.contains(symbol) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut in_block = false;
    let mut brace_depth: i32 = 0;
    let mut in_decl_group = false;
    let mut masked_code = String::new();

    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip masking when line cannot alter block-comment, brace-depth, decl-group, or match symbol.
        if !in_block
            && !line.contains("/*")
            && !line.contains('{')
            && !line.contains('}')
            && !line.contains(symbol)
            && !(brace_depth == 0
                && (in_decl_group
                    || trimmed.starts_with("const")
                    || trimmed.starts_with("var")
                    || trimmed.starts_with("type")))
        {
            continue;
        }
        let mask = code_mask_for_line("go", line, &mut in_block);
        masked_code.clear();
        for (bi, ch) in line.char_indices() {
            masked_code.push(if mask.get(bi).copied().unwrap_or(false) {
                ch
            } else {
                ' '
            });
        }
        let code_head = masked_code.trim();
        if code_head.is_empty() {
            continue;
        }

        if brace_depth == 0 {
            if (code_head.starts_with("const")
                || code_head.starts_with("var")
                || code_head.starts_with("type"))
                && code_head.ends_with('(')
            {
                in_decl_group = true;
            } else if in_decl_group && (code_head == ")" || code_head.starts_with(')')) {
                in_decl_group = false;
            } else if masked_code.contains(symbol) {
                let matched = if in_decl_group {
                    matcher.inner.group_re.is_match(code_head)
                } else {
                    matcher.inner.top_re.is_match(code_head)
                };
                if matched {
                    let col = find_symbol_column(line, &mask, symbol).unwrap_or(1);
                    out.push(IdeReferenceLocation {
                        path: path.to_string(),
                        line: (idx + 1) as u32,
                        column: col,
                        preview: trimmed.to_string(),
                    });
                }
            }
        }

        for ch in masked_code.chars() {
            if ch == '{' {
                brace_depth += 1;
            } else if ch == '}' {
                brace_depth = (brace_depth - 1).max(0);
            }
        }
    }
    out
}

#[allow(dead_code)]
pub(crate) fn is_definition_line(
    lang: &str,
    trimmed: &str,
    sym: &str,
    in_go_decl_group: bool,
) -> bool {
    CompiledDefMatcher::new(lang, sym).is_some_and(|m| m.matches_line(trimmed, in_go_decl_group))
}

struct CompiledImplMatcherInner {
    lang: String,
    re: Regex,
    needles: Vec<String>,
}

/// Precompiled implementation matcher reused across all candidate files per language
/// and cached across navigation requests in a bounded LRU.
#[derive(Clone)]
pub(super) struct CompiledImplMatcher {
    inner: Arc<CompiledImplMatcherInner>,
}

impl CompiledImplMatcher {
    pub(super) fn new(lang: &str, symbol: &str, go_iface_methods: &[String]) -> Option<Self> {
        static CACHE: MatcherLru<(String, String, Vec<String>), CompiledImplMatcher> =
            OnceLock::new();
        let cache =
            CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(NAV_MATCHER_CACHE_CAP)));
        let key = (
            lang.to_string(),
            symbol.to_string(),
            go_iface_methods.to_vec(),
        );
        if let Some(hit) = lru_get(cache, &key) {
            return hit;
        }
        let built = Self::compile(lang, symbol, go_iface_methods);
        lru_put(cache, key, built.clone());
        built
    }

    fn compile(lang: &str, symbol: &str, go_iface_methods: &[String]) -> Option<Self> {
        let escaped = regex::escape(symbol);
        let (pat, needles) = match lang {
            "go" => {
                if !go_iface_methods.is_empty() {
                    let alts = go_iface_methods
                        .iter()
                        .map(|m| regex::escape(m))
                        .collect::<Vec<_>>()
                        .join("|");
                    (
                        format!(r"^func\s*\([^)]+\)\s*(?:{alts})\s*(?:\[[^\]]*\])?\s*\("),
                        go_iface_methods.to_vec(),
                    )
                } else {
                    (
                        format!(r"^func\s*\([^)]+\)\s*{escaped}\s*(?:\[[^\]]*\])?\s*\("),
                        vec![symbol.to_string()],
                    )
                }
            }
            "rust" => (
                format!(
                    r"^(?:unsafe\s+)?impl(?:<[^>]*>)?\s+(?:[A-Za-z0-9_:]+::)*{escaped}(?:<[^>]*>)?\s+for\b|^\s*(?:pub\s+)?(?:async\s+)?fn\s+{escaped}\s*(?:<[^>]*>)?\s*\("
                ),
                vec![symbol.to_string()],
            ),
            "zig" => (
                format!(
                    r#"^\s*(?:pub\s+)?(?:export\s+|extern(?:\s+"[^"]*")?\s+|inline\s+|noinline\s+)?fn\s+{escaped}\s*\("#
                ),
                vec![symbol.to_string()],
            ),
            "c" | "cpp" => (
                format!(
                    r"\b(?:class|struct)\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*(?:public|protected|private)?\s*[^{{]*\b{escaped}\b|\b[A-Za-z_][A-Za-z0-9_]*::{escaped}\s*\("
                ),
                vec![symbol.to_string()],
            ),
            "java" | "kotlin" => (
                format!(
                    r"\b(?:implements|extends)\s+[^{{]*\b{escaped}\b|^(?:(?:public|protected|private|override|open)\s+)+[A-Za-z0-9_<>,.\[\]?\s]+\b{escaped}\s*\("
                ),
                vec![symbol.to_string()],
            ),
            "python" => (
                format!(
                    r"^class\s+[A-Za-z_][A-Za-z0-9_]*\s*\([^)]*\b{escaped}\b|^\s+(?:async\s+)?def\s+{escaped}\s*\("
                ),
                vec![symbol.to_string()],
            ),
            _ => (
                format!(
                    r"\b(?:implements|extends)\s+[^{{]*\b{escaped}\b|^\s*(?:public\s+|async\s+)*{escaped}\s*\("
                ),
                vec![symbol.to_string()],
            ),
        };
        let re = compile_bounded_regex(&pat)?;
        Some(Self {
            inner: Arc::new(CompiledImplMatcherInner {
                lang: lang.to_string(),
                re,
                needles,
            }),
        })
    }
}

#[allow(dead_code)]
pub(super) fn find_implementations_in_content(
    path: &str,
    lang: &str,
    content: &str,
    symbol: &str,
    go_iface_methods: &[String],
) -> Vec<IdeReferenceLocation> {
    let Some(matcher) = CompiledImplMatcher::new(lang, symbol, go_iface_methods) else {
        return Vec::new();
    };
    find_implementations_with_matcher(path, content, symbol, &matcher)
}

pub(super) fn find_implementations_with_matcher(
    path: &str,
    content: &str,
    symbol: &str,
    matcher: &CompiledImplMatcher,
) -> Vec<IdeReferenceLocation> {
    if matcher.inner.needles.is_empty()
        || !matcher
            .inner
            .needles
            .iter()
            .any(|n| !n.is_empty() && content.contains(n.as_str()))
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut in_block = false;
    let lang = matcher.inner.lang.as_str();
    for (idx, line) in content.lines().enumerate() {
        let has_needle = matcher
            .inner
            .needles
            .iter()
            .any(|n| !n.is_empty() && line.contains(n.as_str()));
        if !in_block && !has_needle && !line.contains("/*") {
            continue;
        }
        let mask = code_mask_for_line(lang, line, &mut in_block);
        if !has_needle {
            continue;
        }
        let trimmed = line.trim();
        if matcher.inner.re.is_match(trimmed) {
            let col = find_symbol_column(line, &mask, symbol).unwrap_or(1);
            out.push(IdeReferenceLocation {
                path: path.to_string(),
                line: (idx + 1) as u32,
                column: col,
                preview: trimmed.to_string(),
            });
        }
    }
    out
}

/// Zero-allocation exact equivalent of `^type\s+{iface_name}\s+interface\s*\{`.
fn matches_go_interface_header(t: &str, iface_name: &str) -> bool {
    let Some(rest) = t.strip_prefix("type") else {
        return false;
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return false;
    }
    let Some(rest) = rest.trim_start().strip_prefix(iface_name) else {
        return false;
    };
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return false;
    }
    let Some(rest) = rest.trim_start().strip_prefix("interface") else {
        return false;
    };
    rest.trim_start().starts_with('{')
}

pub(super) fn extract_go_interface_methods(content: &str, iface_name: &str) -> Vec<String> {
    if iface_name.is_empty() || !content.contains(iface_name) {
        return Vec::new();
    }
    let mut in_iface = false;
    let mut methods = Vec::new();
    static RE_M: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Za-z_][A-Za-z0-9_]*)\s*\(").expect("valid static regex")
    });
    let m_re = &*RE_M;
    for line in content.lines() {
        let t = line.split("//").next().unwrap_or("").trim();
        if !in_iface {
            if matches_go_interface_header(t, iface_name) {
                in_iface = true;
            }
            continue;
        }
        if t.starts_with('}') {
            break;
        }
        if let Some(cap) = m_re.captures(t) {
            methods.push(cap[1].to_string());
        }
    }
    methods
}

pub(crate) fn extract_symbol_and_qualifier(
    explicit: Option<&str>,
    lang: &str,
    content: &str,
    line: u32,
    column: u32,
) -> Option<(String, Option<String>)> {
    let explicit_clean = explicit.map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = explicit_clean {
        if let Some((q, sym)) = s.rsplit_once("::").or_else(|| s.rsplit_once('.')) {
            return Some((sym.to_string(), Some(q.to_string())));
        }
    }
    let sym = match explicit_clean {
        Some(s) => s.to_string(),
        None => {
            if lang == "shell" {
                extract_shell_ident_at(content, line, column)?
            } else {
                extract_identifier_at(content, line, column)?
            }
        }
    };
    let Some(raw_line) = content.lines().nth(line.saturating_sub(1) as usize) else {
        return Some((sym, None));
    };
    let line_str = crate::text_pos::strip_cr(raw_line);
    if line_str.is_empty() {
        return Some((sym, None));
    }
    let mut b_pos =
        crate::text_pos::utf16_col_to_byte_idx(line_str, column.saturating_sub(1) as usize);
    if b_pos >= line_str.len() {
        b_pos = line_str
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0);
    }
    while let Some((prev_idx, prev_ch)) = line_str[..b_pos].char_indices().next_back() {
        if is_ident_char(prev_ch) || (lang == "shell" && prev_ch == '-') {
            b_pos = prev_idx;
        } else {
            break;
        }
    }
    let qual_end = if line_str[..b_pos].ends_with("::") {
        Some(b_pos - 2)
    } else if line_str[..b_pos].ends_with('.') {
        Some(b_pos - 1)
    } else {
        None
    };
    let mut qualifier = qual_end.and_then(|qe| {
        if qe == 0 {
            return None;
        }
        let mut qs = qe;
        while let Some((prev_idx, prev_ch)) = line_str[..qs].char_indices().next_back() {
            if is_ident_char(prev_ch) {
                qs = prev_idx;
            } else {
                break;
            }
        }
        (qs < qe).then(|| line_str[qs..qe].to_string())
    });

    if qualifier.is_none() && explicit_clean.is_some() {
        for sep in ["::", "."] {
            let needle = format!("{sep}{sym}");
            let mut search_from = 0usize;
            while let Some(rel_idx) = line_str[search_from..].find(&needle) {
                let sep_byte = search_from + rel_idx;
                let after_byte = sep_byte + needle.len();
                let boundary_ok = line_str[after_byte..]
                    .chars()
                    .next()
                    .is_none_or(|c| !is_ident_char(c));
                if boundary_ok && sep_byte > 0 {
                    let mut qs = sep_byte;
                    while let Some((prev_idx, prev_ch)) = line_str[..qs].char_indices().next_back()
                    {
                        if is_ident_char(prev_ch) {
                            qs = prev_idx;
                        } else {
                            break;
                        }
                    }
                    if qs < sep_byte {
                        qualifier = Some(line_str[qs..sep_byte].to_string());
                        break;
                    }
                }
                search_from = after_byte;
            }
            if qualifier.is_some() {
                break;
            }
        }
    }

    Some((sym, qualifier))
}

fn extract_shell_ident_at(content: &str, line: u32, column: u32) -> Option<String> {
    let raw_line = content.lines().nth(line.saturating_sub(1) as usize)?;
    let line_str = crate::text_pos::strip_cr(raw_line);
    if line_str.is_empty() {
        return None;
    }
    let is_sh = |c: char| is_ident_char(c) || c == '-';
    let mut b_pos =
        crate::text_pos::utf16_col_to_byte_idx(line_str, column.saturating_sub(1) as usize);
    if b_pos >= line_str.len() {
        b_pos = line_str.char_indices().next_back().map(|(i, _)| i)?;
    }
    let cur_ch = line_str[b_pos..].chars().next()?;
    if !is_sh(cur_ch) {
        if let Some((prev_idx, prev_ch)) = line_str[..b_pos].char_indices().next_back() {
            if is_sh(prev_ch) {
                b_pos = prev_idx;
            } else {
                return None;
            }
        } else {
            return None;
        }
    }
    let mut s = b_pos;
    while let Some((prev_idx, prev_ch)) = line_str[..s].char_indices().next_back() {
        if is_sh(prev_ch) {
            s = prev_idx;
        } else {
            break;
        }
    }
    let mut e = b_pos;
    for ch in line_str[b_pos..].chars() {
        if is_sh(ch) {
            e += ch.len_utf8();
        } else {
            break;
        }
    }
    let out = &line_str[s..e];
    (!out.is_empty()).then(|| out.to_string())
}

fn find_symbol_column(line: &str, mask: &[bool], symbol: &str) -> Option<u32> {
    let mut from = 0;
    while let Some(rel) = line[from..].find(symbol) {
        let s = from + rel;
        let e = s + symbol.len();
        let code_ok = mask.get(s..e).is_some_and(|sl| sl.iter().all(|&b| b));
        if code_ok {
            return Some(crate::text_pos::byte_idx_to_utf16_col(line, s) as u32 + 1);
        }
        from = s + line[s..].chars().next().map_or(1, char::len_utf8);
    }
    line.find(symbol)
        .map(|s| crate::text_pos::byte_idx_to_utf16_col(line, s) as u32 + 1)
}

#[cfg(test)]
mod perf_guard_tests {
    use super::*;

    #[test]
    fn perf_guard_navigation_matchers_lru_cache_compiles_once_and_matches_go_iface_zero_regex() {
        let sym = "PerfGuardNavSym_Unique_3A";
        let def0 = CompiledDefMatcher::new("rust", sym).expect("def matcher");
        for _ in 0..50 {
            let m = CompiledDefMatcher::new("rust", sym).expect("def matcher");
            assert!(
                Arc::ptr_eq(&def0.inner, &m.inner),
                "warm CompiledDefMatcher::new must return cached Arc instance"
            );
            assert!(m.matches_line(&format!("pub async fn {sym}() {{"), false));
        }

        let go0 = CompiledGoPkgDefMatcher::new(sym, true).expect("go pkg matcher");
        for _ in 0..50 {
            let m = CompiledGoPkgDefMatcher::new(sym, true).expect("go pkg matcher");
            assert!(
                Arc::ptr_eq(&go0.inner, &m.inner),
                "warm CompiledGoPkgDefMatcher::new must return cached Arc instance"
            );
            assert!(m
                .inner
                .top_re
                .is_match(&format!("func (s *Svc) {sym}() {{")));
        }

        let iface_methods = vec!["Read".to_string(), "Write".to_string()];
        let impl0 = CompiledImplMatcher::new("go", sym, &iface_methods).expect("impl matcher");
        for _ in 0..50 {
            let m = CompiledImplMatcher::new("go", sym, &iface_methods).expect("impl matcher");
            assert!(
                Arc::ptr_eq(&impl0.inner, &m.inner),
                "warm CompiledImplMatcher::new must return cached Arc instance"
            );
            assert!(m
                .inner
                .re
                .is_match("func (f *File) Read(p []byte) (int, error) {"));
        }

        // Zero-regex Go interface header extraction parity
        let src = "package p\ntype Reader interface {\n\tRead(p []byte) (int, error) // comment\n\tClose() error\n}\n";
        assert_eq!(
            extract_go_interface_methods(src, "Reader"),
            vec!["Read".to_string(), "Close".to_string()]
        );
        assert!(extract_go_interface_methods(
            "type ReaderExtra interface {\n\tRead()\n}\n",
            "Reader"
        )
        .is_empty());
        assert!(
            extract_go_interface_methods("typeReader interface {\n\tRead()\n}\n", "Reader")
                .is_empty()
        );
    }
}
