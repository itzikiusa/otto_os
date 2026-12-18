//! Hierarchical Document Structure (`document_symbols`) parser across Built-in & Plugin Languages.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::types::{detect_language, IdeSymbolNode};

use super::code_mask_for_line;
use super::symbols_data::{parse_csv_symbols, parse_json_symbols, parse_shell_symbols};

pub(super) struct RawSymbol {
    pub(super) name: String,
    pub(super) kind: String,
    pub(super) detail: Option<String>,
    pub(super) line: u32,
    pub(super) end_line: u32,
    pub(super) indent: usize,
    pub(super) is_container: bool,
}

impl RawSymbol {
    pub(super) fn into_node(self) -> IdeSymbolNode {
        IdeSymbolNode {
            name: self.name,
            kind: self.kind,
            detail: self.detail,
            line: self.line,
            end_line: self.end_line,
            children: Vec::new(),
        }
    }
}

pub fn parse_document_symbols(path: &str, lang: &str, content: &str) -> Vec<IdeSymbolNode> {
    let effective = if lang.is_empty() || lang == "plaintext" {
        detect_language(path).unwrap_or("plaintext")
    } else {
        lang
    };
    let lower = effective.to_ascii_lowercase();
    if matches!(lower.as_str(), "json" | "jsonc" | "jsonl") {
        return parse_json_symbols(path, &lower, content);
    }
    // Jenkinsfiles and Groovy (shared-library) files: the pipeline parser's outline.
    if lower == "jenkinsfile" || (lower == "groovy" && path.ends_with(".groovy")) {
        return jenkins_symbols(content);
    }
    let lines: Vec<&str> = content.lines().collect();
    if lines.is_empty() {
        return Vec::new();
    }
    match lower.as_str() {
        "python" => parse_python_symbols(&lines),
        "shell" | "bash" | "sh" | "zsh" => parse_shell_symbols(&lines),
        "csv" | "tsv" => parse_csv_symbols(path, &lower, &lines),
        "markdown" => parse_markdown_symbols(&lines),
        "makefile" => parse_makefile_symbols(&lines),
        other => parse_brace_language_symbols(other, &lines),
    }
}

/// pipeline → sections, stages → steps (parallel / matrix stages, `post`), or the
/// Scripted `node` / `stage` / `parallel` tree with functions and classes.
fn jenkins_symbols(content: &str) -> Vec<IdeSymbolNode> {
    fn node(p: &otto_jenkins::dsl::Parsed, n: &otto_jenkins::dsl::OutlineNode) -> IdeSymbolNode {
        IdeSymbolNode {
            name: n.name.clone(),
            kind: n.kind.to_string(),
            detail: n.detail.clone(),
            line: p.line_col(n.span.start).0,
            end_line: p.line_col(n.span.end).0,
            children: n.children.iter().map(|c| node(p, c)).collect(),
        }
    }
    let p = otto_jenkins::dsl::parse(content);
    otto_jenkins::dsl::outline(&p)
        .iter()
        .map(|n| node(&p, n))
        .collect()
}

fn parse_brace_language_symbols(lang: &str, lines: &[&str]) -> Vec<IdeSymbolNode> {
    let brace_ends = compute_brace_block_ends(lang, lines);
    // TS/JS class fields, abstract methods and enum members look like statements on
    // their own; they count only directly inside a class or enum body.
    let openers = if matches!(lang, "javascript" | "typescript" | "svelte" | "vue") {
        innermost_block_openers(lang, lines)
    } else {
        Vec::new()
    };
    let mut member_bodies: BTreeMap<u32, bool> = BTreeMap::new(); // opener line → is enum
    let mut raw = Vec::new();
    for (idx, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        // In TS/JS `#token` is a private field, not a comment.
        let private_field = !openers.is_empty()
            && trimmed.strip_prefix('#').is_some_and(|r| {
                r.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
            });
        if trimmed.is_empty()
            || ["//", "/*", "*", "#"]
                .iter()
                .any(|p| trimmed.starts_with(p) && !private_field)
        {
            continue;
        }
        let line_no = (idx + 1) as u32;
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        let matched = match_brace_symbol(lang, trimmed).or_else(|| {
            let opener = openers.get(idx).copied().flatten()?;
            match_ts_member(trimmed, *member_bodies.get(&opener)?)
        });
        if let Some((name, kind, detail, is_container)) = matched {
            if matches!(kind.as_str(), "class" | "enum") && trimmed.ends_with('{') {
                member_bodies.insert(line_no, kind == "enum");
            }
            let end_line = brace_ends
                .get(&line_no)
                .copied()
                .unwrap_or(line_no)
                .max(line_no);
            raw.push(RawSymbol {
                name,
                kind,
                detail,
                line: line_no,
                end_line,
                indent,
                is_container,
            });
        }
    }
    nest_symbols(raw, false)
}

pub(super) fn match_brace_symbol(
    lang: &str,
    trimmed: &str,
) -> Option<(String, String, Option<String>, bool)> {
    match lang {
        "rust" => match_rust_symbol(trimmed),
        "go" => match_go_symbol(trimmed),
        "zig" => match_zig_symbol(trimmed),
        "c" | "cpp" => match_cpp_symbol(trimmed),
        "java" | "kotlin" => match_jvm_symbol(trimmed),
        "csharp" => match_csharp_symbol(trimmed),
        "fsharp" => match_fsharp_symbol(trimmed),
        "javascript" | "typescript" | "svelte" | "vue" => match_ts_symbol(trimmed),
        "protobuf" => match_proto_symbol(trimmed),
        "graphql" => match_graphql_symbol(trimmed),
        _ => match_ts_symbol(trimmed).or_else(|| match_rust_symbol(trimmed)),
    }
}

fn match_rust_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_C: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(struct|enum|trait|mod)\s+([A-Za-z_][A-Za-z0-9_]*)",
            )
            .expect("valid static regex")
    });
    static RE_IMPL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:unsafe\s+)?impl(?:<[^>]*>)?\s+([^{]+?)\s*\{").expect("valid static regex")
    });
    static RE_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)",
            )
            .expect("valid static regex")
    });
    static RE_CONST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:pub(?:\([^)]*\))?\s+)?(const|static|type)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid static regex")
    });

    if let Some(cap) = RE_C.captures(trimmed) {
        return Some((cap[2].to_string(), cap[1].to_string(), None, true));
    }
    if let Some(cap) = RE_IMPL.captures(trimmed) {
        let mut target = String::with_capacity(cap[1].len() + 5);
        target.push_str("impl");
        for w in cap[1].split_whitespace() {
            target.push(' ');
            target.push_str(w);
        }
        return Some((target, "impl".into(), None, true));
    }
    if let Some(cap) = RE_FN.captures(trimmed) {
        let params = cap[2].trim();
        let is_m = params.starts_with("&self")
            || params.starts_with("&mut self")
            || params.starts_with("self");
        let kind = if is_m { "method" } else { "function" };
        return Some((
            cap[1].to_string(),
            kind.into(),
            Some(format!("({params})")),
            false,
        ));
    }
    let cap = RE_CONST.captures(trimmed)?;
    Some((cap[2].to_string(), cap[1].to_string(), None, false))
}

fn match_go_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^type\s+([A-Za-z_][A-Za-z0-9_]*)(?:\[[^\]]*\])?\s+(struct|interface)\b")
            .expect("valid static regex")
    });
    static RE_TYPE_ALIAS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+=").expect("valid static regex")
    });
    static RE_M: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^func\s*\(([^)]+)\)\s*([A-Za-z_][A-Za-z0-9_]*)\s*(?:\[[^\]]*\])?\s*\(([^)]*)\)",
        )
        .expect("valid static regex")
    });
    static RE_F: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^func\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:\[[^\]]*\])?\s*\(([^)]*)\)")
            .expect("valid static regex")
    });
    static RE_C: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(const|var)\s+([A-Za-z_][A-Za-z0-9_]*)").expect("valid static regex")
    });

    if let Some(cap) = RE_TYPE.captures(trimmed) {
        return Some((cap[1].to_string(), cap[2].to_string(), None, true));
    }
    if let Some(cap) = RE_TYPE_ALIAS.captures(trimmed) {
        return Some((cap[1].to_string(), "type".into(), None, false));
    }
    if let Some(cap) = RE_M.captures(trimmed) {
        return Some((
            cap[2].to_string(),
            "method".into(),
            Some(format!("({})", cap[1].trim())),
            false,
        ));
    }
    if let Some(cap) = RE_F.captures(trimmed) {
        return Some((
            cap[1].to_string(),
            "function".into(),
            Some(format!("({})", cap[2].trim())),
            false,
        ));
    }
    let cap = RE_C.captures(trimmed)?;
    Some((cap[2].to_string(), cap[1].to_string(), None, false))
}

fn match_zig_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:pub\s+)?const\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(?:(?:packed|extern)\s+)?(struct|enum|union|opaque|error)\b",
            )
            .expect("valid static regex")
    });
    static RE_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r#"^(?:pub\s+)?(?:export\s+|extern(?:\s+"[^"]*")?\s+|inline\s+|noinline\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)"#,
            )
            .expect("valid static regex")
    });
    static RE_TEST_STR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^test\s+"([^"]+)"\s*\{"#).expect("valid static regex"));
    static RE_TEST_IDENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^test\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{").expect("valid static regex")
    });
    static RE_CONST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:pub\s+)?(?:threadlocal\s+)?(const|var)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid static regex")
    });

    if let Some(cap) = RE_TYPE.captures(trimmed) {
        return Some((cap[1].to_string(), cap[2].to_string(), None, true));
    }
    if let Some(cap) = RE_FN.captures(trimmed) {
        let params = cap[2].trim();
        let is_m = params.starts_with("self:") || params.starts_with("self ");
        let kind = if is_m { "method" } else { "function" };
        return Some((
            cap[1].to_string(),
            kind.into(),
            Some(format!("({params})")),
            false,
        ));
    }
    if let Some(cap) = RE_TEST_STR.captures(trimmed) {
        return Some((cap[1].to_string(), "test".into(), None, false));
    }
    if let Some(cap) = RE_TEST_IDENT.captures(trimmed) {
        return Some((cap[1].to_string(), "test".into(), None, false));
    }
    let cap = RE_CONST.captures(trimmed)?;
    Some((cap[2].to_string(), cap[1].to_string(), None, false))
}

fn match_cpp_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_NS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:inline\s+)?namespace\s+([A-Za-z_][A-Za-z0-9_:]*)")
            .expect("valid static regex")
    });
    static RE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:template\s*<[^>]*>\s*)?(?:typedef\s+)?(class|struct|enum\s+class|enum|union)\s+(?:[A-Z0-9_]+_API\s+)?([A-Za-z_][A-Za-z0-9_]*)",
            )
            .expect("valid static regex")
    });
    static RE_GTEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:TEST|TEST_F|TEST_P|TYPED_TEST)\s*\(\s*([A-Za-z_][A-Za-z0-9_]*)\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\s*\)",
            )
            .expect("valid static regex")
    });
    static RE_CATCH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(?:TEST_CASE|SCENARIO)\s*\(\s*"([^"]+)""#).expect("valid static regex")
    });
    static RE_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:template\s*<[^>]*>\s*)?(?:static|inline|virtual|explicit|constexpr|consteval|extern|friend|override|final|unsigned|signed|const|volatile)\s+)*(?:[A-Za-z_][A-Za-z0-9_:<>*,&\s]*?)\s+([A-Za-z_~][A-Za-z0-9_:~]*)\s*\(([^)]*)\)\s*(?:const\s*)?(?:noexcept(?:\([^)]*\))?\s*)?(?:override\s*)?(?:final\s*)?(?:\{|->|;)",
            )
            .expect("valid static regex")
    });

    if let Some(cap) = RE_NS.captures(trimmed) {
        return Some((cap[1].to_string(), "namespace".into(), None, true));
    }
    if let Some(cap) = RE_TYPE.captures(trimmed) {
        let kind = if cap[1].starts_with("enum") {
            "enum"
        } else {
            &cap[1]
        };
        return Some((cap[2].to_string(), kind.into(), None, true));
    }
    if let Some(cap) = RE_GTEST.captures(trimmed) {
        return Some((
            format!("{}.{}", &cap[1], &cap[2]),
            "test".into(),
            None,
            false,
        ));
    }
    if let Some(cap) = RE_CATCH.captures(trimmed) {
        return Some((cap[1].to_string(), "test".into(), None, false));
    }
    if trimmed.starts_with("return ")
        || trimmed.starts_with("if ")
        || trimmed.starts_with("if(")
        || trimmed.starts_with("for ")
        || trimmed.starts_with("for(")
        || trimmed.starts_with("while ")
        || trimmed.starts_with("while(")
        || trimmed.starts_with("switch ")
        || trimmed.starts_with("switch(")
        || trimmed.starts_with("catch ")
        || trimmed.starts_with("catch(")
        || trimmed.starts_with("else ")
    {
        return None;
    }
    let cap = RE_FN.captures(trimmed)?;
    let full_name = &cap[1];
    let params = cap[2].trim();
    if matches!(
        full_name,
        "if" | "for" | "while" | "switch" | "catch" | "return" | "sizeof" | "alignof" | "decltype"
    ) {
        return None;
    }
    let kind = if full_name.contains("::") {
        "method"
    } else {
        "function"
    };
    Some((
        full_name.to_string(),
        kind.into(),
        Some(format!("({params})")),
        false,
    ))
}

fn match_jvm_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_CLS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|abstract|final|static|sealed|non-sealed|open|data|internal|annotation|value|inline|inner|enum|expect|actual)\s+)*(class|interface|enum|record|object)\s+([A-Za-z_][A-Za-z0-9_]*)",
            )
            .expect("valid static regex")
    });
    static RE_COMPANION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^companion\s+object(?:\s+([A-Za-z_][A-Za-z0-9_]*))?\b")
            .expect("valid static regex")
    });
    static RE_KT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|internal|override|open|final|abstract|suspend|inline|tailrec|operator|infix|external|expect|actual)\s+)*fun\s+(?:<[^>]*>\s+)?(?:[A-Za-z_][A-Za-z0-9_<>,.?* ]*\.)?`?([A-Za-z0-9_ ]+?)`?\s*\(([^)]*)\)",
            )
            .expect("valid static regex")
    });
    static RE_M: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|static|final|synchronized|abstract|default|native)\s+)*(?:<[^>]+>\s+)?(?:[A-Za-z_][A-Za-z0-9_<>,.\[\]?]*\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)\s*(?:throws\s+[^{;]+)?(?:\{|;)",
            )
            .expect("valid static regex")
    });

    if let Some(cap) = RE_COMPANION.captures(trimmed) {
        let name = cap
            .get(1)
            .map(|m| m.as_str().to_string())
            .unwrap_or_else(|| "Companion".into());
        return Some((name, "object".into(), None, true));
    }
    if let Some(cap) = RE_CLS.captures(trimmed) {
        return Some((cap[2].to_string(), cap[1].to_string(), None, true));
    }
    if let Some(cap) = RE_KT.captures(trimmed) {
        return Some((
            cap[1].trim().to_string(),
            "method".into(),
            Some(format!("({})", cap[2].trim())),
            false,
        ));
    }
    if [
        "if ", "if(", "for ", "for(", "while ", "while(", "switch ", "switch(", "catch ", "catch(",
        "return ", "new ", "super(", "this(", "throw ",
    ]
    .iter()
    .any(|p| trimmed.starts_with(p))
    {
        return None;
    }
    let cap = RE_M.captures(trimmed)?;
    Some((
        cap[1].to_string(),
        "method".into(),
        Some(format!("({})", cap[2].trim())),
        false,
    ))
}

fn match_csharp_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_NS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^namespace\s+([A-Za-z_][A-Za-z0-9_.]*)").expect("valid static regex")
    });
    static RE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|internal|static|abstract|sealed|partial|readonly|ref|file|new)\s+)*(class|struct|interface|enum|record(?:\s+struct|\s+class)?)\s+([A-Za-z_][A-Za-z0-9_]*)",
            )
            .expect("valid static regex")
    });
    static RE_METHOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|internal|static|async|virtual|override|sealed|abstract|extern|unsafe|new|partial)\s+)+(?:[A-Za-z0-9_<>,.\[\]?\s]+?\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]+>)?\s*\(([^)]*)\)",
            )
            .expect("valid static regex")
    });
    static RE_PROP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|internal|static|virtual|override|sealed|abstract|required|new)\s+)+[A-Za-z0-9_<>,.\[\]?]+\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:\{\s*(?:get|set|init)|=>)",
            )
            .expect("valid static regex")
    });

    if let Some(cap) = RE_NS.captures(trimmed) {
        return Some((cap[1].to_string(), "namespace".into(), None, true));
    }
    if let Some(cap) = RE_TYPE.captures(trimmed) {
        let raw_kind = cap[1].split_whitespace().next().unwrap_or("class");
        let kind = if raw_kind == "record" {
            "class"
        } else {
            raw_kind
        };
        return Some((cap[2].to_string(), kind.into(), None, true));
    }
    if [
        "if ", "if(", "for ", "for(", "foreach ", "foreach(", "while ", "while(", "switch ",
        "switch(", "catch ", "catch(", "using ", "using(", "lock ", "lock(", "return ", "new ",
        "throw ",
    ]
    .iter()
    .any(|p| trimmed.starts_with(p))
    {
        return None;
    }
    if let Some(cap) = RE_METHOD.captures(trimmed) {
        return Some((
            cap[1].to_string(),
            "method".into(),
            Some(format!("({})", cap[2].trim())),
            false,
        ));
    }
    let cap = RE_PROP.captures(trimmed)?;
    Some((cap[1].to_string(), "property".into(), None, false))
}

fn match_fsharp_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_MOD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(namespace|module)\s+(?:rec\s+)?([A-Za-z_][A-Za-z0-9_.]*)")
            .expect("valid static regex")
    });
    static RE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^type\s+(?:private\s+|internal\s+|public\s+)?([A-Za-z_][A-Za-z0-9_']*)")
            .expect("valid static regex")
    });
    static RE_LET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:let|member|static\s+member|override)\s+(?:rec\s+)?(?:inline\s+)?(?:private\s+|internal\s+)?(?:[A-Za-z_][A-Za-z0-9_]*\.)?(?:``([^`]+)``|([A-Za-z_][A-Za-z0-9_']*))\b",
            )
            .expect("valid static regex")
    });

    if let Some(cap) = RE_MOD.captures(trimmed) {
        return Some((cap[2].to_string(), cap[1].to_string(), None, true));
    }
    if let Some(cap) = RE_TYPE.captures(trimmed) {
        return Some((cap[1].to_string(), "class".into(), None, true));
    }
    let cap = RE_LET.captures(trimmed)?;
    let name = cap.get(1).or_else(|| cap.get(2))?.as_str();
    Some((name.to_string(), "function".into(), None, false))
}

fn match_ts_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE_T: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:export\s+)?(?:default\s+)?(?:abstract\s+)?(class|interface|enum|namespace|type)\s+([A-Za-z_$][A-Za-z0-9_$]*)",
            )
            .expect("valid static regex")
    });
    static RE_FN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s*\*?\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)",
            )
            .expect("valid static regex")
    });
    static RE_ARR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:export\s+)?(const|let)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?\(([^)]*)\)\s*(?::\s*[^=]+?)?\s*=>",
            )
            .expect("valid static regex")
    });
    static RE_M: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(?:(?:public|private|protected|static|readonly|async|get|set)\s+)*([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)\s*(?::\s*[^{]+)?\{",
            )
            .expect("valid static regex")
    });

    if let Some(cap) = RE_T.captures(trimmed) {
        let kind = cap[1].to_string();
        return Some((cap[2].to_string(), kind.clone(), None, kind != "type"));
    }
    if let Some(cap) = RE_FN.captures(trimmed) {
        return Some((
            cap[1].to_string(),
            "function".into(),
            Some(format!("({})", cap[2].trim())),
            false,
        ));
    }
    if let Some(cap) = RE_ARR.captures(trimmed) {
        return Some((
            cap[2].to_string(),
            "function".into(),
            Some(format!("({})", cap[3].trim())),
            false,
        ));
    }
    if ["if", "for", "while", "switch", "catch"]
        .iter()
        .any(|kw| trimmed.starts_with(kw) && trimmed[kw.len()..].starts_with([' ', '(']))
    {
        return None;
    }
    let cap = RE_M.captures(trimmed)?;
    Some((
        cap[1].to_string(),
        "method".into(),
        Some(format!("({})", cap[2].trim())),
        false,
    ))
}

fn match_proto_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(service|message|enum|rpc)\s+([A-Za-z_][A-Za-z0-9_]*)")
            .expect("valid static regex")
    });
    let cap = RE.captures(trimmed)?;
    let kind = cap[1].to_string();
    Some((cap[2].to_string(), kind.clone(), None, kind != "rpc"))
}

fn match_graphql_symbol(trimmed: &str) -> Option<(String, String, Option<String>, bool)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
                r"^(type|input|interface|enum|union|query|mutation|subscription)\s+([A-Za-z_][A-Za-z0-9_]*)",
            )
            .expect("valid static regex")
    });
    let cap = RE.captures(trimmed)?;
    Some((cap[2].to_string(), cap[1].to_string(), None, true))
}

fn leaf_symbol(name: impl Into<String>, kind: impl Into<String>, ln: u32) -> IdeSymbolNode {
    IdeSymbolNode {
        name: name.into(),
        kind: kind.into(),
        detail: None,
        line: ln,
        end_line: ln,
        children: Vec::new(),
    }
}

pub(super) fn parse_python_symbols(lines: &[&str]) -> Vec<IdeSymbolNode> {
    static RE_CLS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^class\s+([A-Za-z_][A-Za-z0-9_]*)").expect("valid static regex")
    });
    static RE_DEF: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(([^)]*)\)")
            .expect("valid static regex")
    });
    static RE_CONST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Z][A-Z0-9_]{1,})\s*=").expect("valid static regex"));
    let re_cls = &*RE_CLS;
    let re_def = &*RE_DEF;
    let re_const = &*RE_CONST;
    let mut raw = Vec::new();
    for (idx, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        let line_no = (idx + 1) as u32;
        if let Some(cap) = re_cls.captures(trimmed) {
            let end_line = find_python_block_end(lines, idx, indent);
            raw.push(RawSymbol {
                name: cap[1].to_string(),
                kind: "class".into(),
                detail: None,
                line: line_no,
                end_line,
                indent,
                is_container: true,
            });
        } else if let Some(cap) = re_def.captures(trimmed) {
            let end_line = find_python_block_end(lines, idx, indent);
            let kind = if indent > 0 { "method" } else { "function" }.into();
            raw.push(RawSymbol {
                name: cap[1].to_string(),
                kind,
                detail: Some(format!("({})", cap[2].trim())),
                line: line_no,
                end_line,
                indent,
                is_container: true,
            });
        } else if indent == 0 {
            if let Some(cap) = re_const.captures(trimmed) {
                raw.push(RawSymbol {
                    name: cap[1].to_string(),
                    kind: "constant".into(),
                    detail: None,
                    line: line_no,
                    end_line: line_no,
                    indent: 0,
                    is_container: false,
                });
            }
        }
    }
    nest_symbols(raw, true)
}

fn find_python_block_end(lines: &[&str], start_idx: usize, base_indent: usize) -> u32 {
    let mut last_line = (start_idx + 1) as u32;
    for (offset, &line) in lines.iter().enumerate().skip(start_idx + 1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if line.chars().take_while(|c| c.is_whitespace()).count() <= base_indent {
            break;
        }
        last_line = (offset + 1) as u32;
    }
    last_line
}

fn parse_markdown_symbols(lines: &[&str]) -> Vec<IdeSymbolNode> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(idx, &line)| {
            let trimmed = line.trim_start();
            let level = trimmed.chars().take_while(|&c| c == '#').count();
            let title = (1..=6).contains(&level).then(|| trimmed[level..].trim())?;
            (!title.is_empty()).then(|| leaf_symbol(title, format!("h{level}"), (idx + 1) as u32))
        })
        .collect()
}

fn parse_makefile_symbols(lines: &[&str]) -> Vec<IdeSymbolNode> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Za-z][A-Za-z0-9._-]*)\s*:(?:[^=]|$)").expect("valid static regex")
    });
    let re = &*RE;
    lines
        .iter()
        .enumerate()
        .filter_map(|(idx, &line)| {
            Some(leaf_symbol(
                &re.captures(line)?[1],
                "target",
                (idx + 1) as u32,
            ))
        })
        .collect()
}

/// A class or enum body member: `#token: string`, `retries = 3;`, `onError = (e) => …`,
/// `abstract find(): T;`, or an enum's `Active = 'a',`.
fn match_ts_member(trimmed: &str, in_enum: bool) -> Option<(String, String, Option<String>, bool)> {
    const MODS: &str = r"^(?:(?:public|private|protected|static|readonly|abstract|override|declare|accessor|async)\s+)*";
    static RE_ENUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:=[^,]*)?,?$").expect("valid static regex")
    });
    static RE_SIG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"{MODS}(#?[A-Za-z_$][A-Za-z0-9_$]*)\??\s*(?:<[^>]*>)?\s*\(([^)]*)\)\s*(?::[^;{{]+)?;$"
        ))
        .expect("valid static regex")
    });
    static RE_FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"{MODS}(#?[A-Za-z_$][A-Za-z0-9_$]*)[?!]?\s*(?::\s*[^=;]+?)?\s*(?:=\s*(.*?))?;?$"
        ))
        .expect("valid static regex")
    });
    if in_enum {
        let cap = RE_ENUM.captures(trimmed)?;
        return Some((cap[1].to_string(), "constant".into(), None, false));
    }
    if let Some(cap) = RE_SIG.captures(trimmed) {
        return Some((
            cap[1].to_string(),
            "method".into(),
            Some(format!("({})", cap[2].trim())),
            false,
        ));
    }
    let cap = RE_FIELD.captures(trimmed)?;
    let arrow = cap.get(2).is_some_and(|v| {
        (v.as_str().starts_with('(') && v.as_str().contains("=>"))
            || v.as_str().starts_with("async")
    });
    Some((
        cap[1].to_string(),
        if arrow { "method" } else { "field" }.into(),
        None,
        false,
    ))
}

/// For each line, the line whose `{` opened the innermost block it starts in.
fn innermost_block_openers(lang: &str, lines: &[&str]) -> Vec<Option<u32>> {
    let mut stack: Vec<u32> = Vec::new();
    let mut out = Vec::with_capacity(lines.len());
    let mut in_block = false;
    for (idx, &line) in lines.iter().enumerate() {
        out.push(stack.last().copied());
        let mask = code_mask_for_line(lang, line, &mut in_block);
        for (byte_idx, ch) in line.char_indices() {
            if !mask.get(byte_idx).copied().unwrap_or(false) {
                continue;
            }
            if ch == '{' {
                stack.push((idx + 1) as u32);
            } else if ch == '}' {
                stack.pop();
            }
        }
    }
    out
}

pub(super) fn compute_brace_block_ends(lang: &str, lines: &[&str]) -> BTreeMap<u32, u32> {
    let mut stack: Vec<u32> = Vec::new();
    let mut ends = BTreeMap::new();
    let mut in_block = false;
    for (idx, &line) in lines.iter().enumerate() {
        let ln = (idx + 1) as u32;
        let mask = code_mask_for_line(lang, line, &mut in_block);
        for (byte_idx, ch) in line.char_indices() {
            if !mask.get(byte_idx).copied().unwrap_or(false) {
                continue;
            }
            if ch == '{' {
                stack.push(ln);
            } else if ch == '}' {
                if let Some(open) = stack.pop() {
                    ends.entry(open).or_insert(ln);
                }
            }
        }
    }
    ends
}

pub(super) fn nest_symbols(raw: Vec<RawSymbol>, by_indent: bool) -> Vec<IdeSymbolNode> {
    let mut stack: Vec<(usize, IdeSymbolNode)> = Vec::new();
    let mut roots: Vec<IdeSymbolNode> = Vec::new();
    let pop_to_parent = |stack: &mut Vec<(usize, IdeSymbolNode)>,
                         roots: &mut Vec<IdeSymbolNode>| {
        if let Some((_, done)) = stack.pop() {
            if let Some((_, p)) = stack.last_mut() {
                p.children.push(done);
            } else {
                roots.push(done);
            }
        }
    };
    for sym in raw {
        while stack.last().is_some_and(|(ind, top)| {
            if by_indent {
                sym.indent <= *ind
            } else {
                sym.line > top.end_line
            }
        }) {
            pop_to_parent(&mut stack, &mut roots);
        }
        let push_container = sym.is_container && (by_indent || sym.end_line > sym.line);
        let indent = sym.indent;
        let node = sym.into_node();
        if push_container {
            stack.push((indent, node));
        } else if let Some((_, p)) = stack.last_mut() {
            p.children.push(node);
        } else {
            roots.push(node);
        }
    }
    while !stack.is_empty() {
        pop_to_parent(&mut stack, &mut roots);
    }
    roots
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn microbench_lazylock_vs_per_call_regex_5k_lines() {
        const PAT: &str = r"^(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(?:<[^>]*>)?\s*\(([^)]*)\)";
        static HOISTED: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(PAT).expect("valid static regex"));

        let lines: Vec<String> = (0..5_000)
            .map(|i| {
                if i % 10 == 0 {
                    format!(
                        "pub async fn handle_request_{i}(req: &Request, id: u64) -> Result<()> {{"
                    )
                } else {
                    format!("    let x_{i} = compute_value({i});")
                }
            })
            .collect();

        // Warm LazyLock once.
        let _ = HOISTED.is_match("");

        let t0 = Instant::now();
        let mut lazy_hits = 0usize;
        for line in &lines {
            if HOISTED.is_match(line) {
                lazy_hits += 1;
            }
        }
        let dt_lazy = t0.elapsed();

        // Compare against compiling per call over 500 lines (extrapolated linearly to 5,000 lines
        // so debug test runs stay fast while giving an exact per-line measurement).
        let sample = 500usize;
        let t1 = Instant::now();
        let mut per_call_hits = 0usize;
        for line in &lines[..sample] {
            #[allow(clippy::regex_creation_in_loops)]
            let re = Regex::new(PAT).expect("valid static regex");
            if re.is_match(line) {
                per_call_hits += 1;
            }
        }
        let dt_per_call_5k = t1.elapsed() * (lines.len() / sample) as u32;

        assert_eq!(lazy_hits, 500);
        assert_eq!(per_call_hits, 50);
        let speedup = dt_per_call_5k.as_secs_f64() / dt_lazy.as_secs_f64().max(1e-9);
        eprintln!(
            "[symbols regex microbench 5,000 lines] LazyLock={dt_lazy:?} per_call_est={dt_per_call_5k:?} speedup={speedup:.1}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup > 20.0,
                "expected LazyLock to be >20x faster than per-call Regex::new, got {speedup:.1}x"
            );
        }
    }
}
