//! C / C++ input, string building and helper functions for `PolyEvaluator`.
//!
//! - Library calls that fill a buffer (`fgets`, `recv`, `scanf`) or build text in one (`sprintf`, `strcat`).
//! - Bodies of same-file helper functions, run with the values of one call.
//! - Whether a Xerces parser still expands external entities.
//!
//! Text the person who runs the program supplies (arguments, environment, files it opens) carries
//! `OPERATOR_INPUT` while it is a whole value: naming a file or a program is what it is for. Once it
//! is joined behind other text (`/srv/files/%s`, `mv %s`) the program meant to limit it, and it counts
//! as any other input.

use super::super::eval::{eval_binary, is_nontrivial_base_prefix, CWE_MASK_XSS, OPERATOR_INPUT};
use super::super::frameworks::c_cpp::{free_name, is_numeric_cpp_type, match_c_sink, split_callee};
use super::super::frameworks::FrameworkSinkHit;
use super::*;

const MAX_INLINE_DEPTH: usize = 3;
const MAX_INLINE_CALLS: u32 = 48;
/// Steps one inlined call may use.
const INLINE_STEPS: u32 = 1_500;

/// Library calls that bring in outside text, and the calls that create a Xerces parser.
const INPUT_TOKENS: &[&str] = &[
    "argv",
    "optarg",
    "getenv",
    "gets",
    "fread",
    "read(",
    "Read(",
    "recv",
    "scanf",
    "getline",
    "getdelim",
    "cin",
    "XercesDOMParser",
    "SAXParser",
    "createXMLReader",
    "createLSParser",
];

/// Environment variables the login session sets, not somebody's input.
pub(super) const SESSION_VARS: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "USERNAME",
    "SHELL",
    "PATH",
    "TMPDIR",
    "TMP",
    "TEMP",
    "PWD",
    "LANG",
    "TERM",
    "DISPLAY",
    "HOSTNAME",
    "EDITOR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// What one C / C++ file declares outside its functions.
#[derive(Default)]
pub(super) struct CFile {
    /// `#define RUN system`
    aliases: HashMap<String, String>,
    globals: HashSet<String>,
    /// Names of `union` types.
    pub(super) unions: HashSet<String>,
    /// Xerces parsers created at file level that nothing in the file configures.
    open_parsers: HashSet<String>,
    /// Functions that read input or create a parser, themselves or through a function they call.
    inputs: HashSet<String>,
    /// Functions called by at least one other function in the same file.
    called: HashSet<String>,
    /// The program answers web requests on standard output.
    prints_html: bool,
}

/// Same-file function bodies by name; a name defined twice is left out.
pub(super) type CFunctions<'t> = HashMap<String, Node<'t>>;

/// What one inlined call returned: the value and the variables at its `return`s.
type Returned = (Option<AbstractValue>, Option<Env>);

/// Evaluator state only C / C++ uses.
#[derive(Default)]
pub(super) struct CState<'a> {
    functions: Option<&'a CFunctions<'a>>,
    /// Functions being run, outermost first.
    stack: Vec<String>,
    returned: Vec<Returned>,
    inlined: u32,
    /// Pointers to a local array or parser, and which one.
    points_to: HashMap<String, String>,
    argv: Option<String>,
    /// References and function pointers, and what they stand for.
    pub(super) other_names: HashMap<String, String>,
    /// Variables holding attacker-controlled integer values (e.g. `atoi(req)`, `scanf("%d", &n)`),
    /// safe for injection CWEs but dangerous in `malloc(n * ...)` (CWE-190) and `memcpy(buf, s, n)` (CWE-120).
    pub(super) tainted_ints: HashSet<String>,
    /// Fixed-size stack arrays (`char buf[64]`) or constant-size heap buffers (`malloc(64)`).
    pub(super) fixed_buffers: HashSet<String>,
}

impl CFile {
    /// The library function behind a macro name.
    pub(super) fn real_name<'t>(&'t self, func: &'t str) -> &'t str {
        self.aliases.get(func).map_or(func, String::as_str)
    }

    /// Whether `node` reads input itself, so its helpers may carry that to a sink.
    pub(super) fn starts_flows(&self, node: Node<'_>, source: &str) -> bool {
        !self.inputs.is_empty()
            && node
                .child_by_field_name("declarator")
                .and_then(|d| extract_c_declarator_ident(d, source.as_bytes()))
                .is_some_and(|name| self.inputs.contains(&name))
    }
}

/// libxml2 option names joined with `|`.
pub(super) fn option_flags(left: &AbstractValue, right: &AbstractValue) -> Option<AbstractValue> {
    let (l, r) = (left.as_const_str(), right.as_const_str());
    let text = format!("{}|{}", l.unwrap_or_default(), r.unwrap_or_default());
    text.contains("XML_PARSE_")
        .then_some(AbstractValue::ConstStr(text))
}

impl<'a> CState<'a> {
    pub(super) fn with_functions(functions: &'a CFunctions<'a>) -> Self {
        Self {
            functions: Some(functions),
            ..Self::default()
        }
    }
}

pub(super) fn is_c(lang: PolyLang) -> bool {
    matches!(lang, PolyLang::C | PolyLang::Cpp)
}

pub(super) fn collect_c_functions<'t>(root: Node<'t>, source: &str) -> CFunctions<'t> {
    let bytes = source.as_bytes();
    let mut found = HashMap::new();
    let mut repeated = HashSet::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "function_definition" {
            if let Some(name) = node
                .child_by_field_name("declarator")
                .and_then(|d| extract_c_declarator_ident(d, bytes))
            {
                if found.insert(name.clone(), node).is_some() {
                    repeated.insert(name);
                }
            }
            continue;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    found.retain(|name, _| !repeated.contains(name));
    found
}

/// Reads macros and file-level variables. String macros go to `constants`.
pub(super) fn collect_c_file(
    root: Node<'_>,
    source: &str,
    functions: &CFunctions<'_>,
    constants: &mut HashMap<String, String>,
) -> CFile {
    let bytes = source.as_bytes();
    let text = |n: Node<'_>| n.utf8_text(bytes).unwrap_or("").trim().to_owned();
    let mut file = CFile {
        prints_html: ["\"QUERY_STRING\"", "\"PATH_INFO\"", "\"REQUEST_METHOD\""]
            .iter()
            .any(|v| source.contains(v))
            && (source.contains("text/html") || !source.contains("text/plain")),
        ..CFile::default()
    };
    // `#define GETENV getenv`
    let renamed: Vec<&str> = source
        .lines()
        .filter_map(|l| {
            l.trim_start()
                .strip_prefix("#define ")?
                .trim()
                .split_once(' ')
        })
        .filter(|(_, value)| INPUT_TOKENS.contains(&value.trim()))
        .map(|(name, _)| name)
        .collect();
    let mut callers: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut readers: Vec<&str> = Vec::new();
    for (name, node) in functions {
        let body = node.utf8_text(bytes).unwrap_or("");
        if INPUT_TOKENS
            .iter()
            .chain(&renamed)
            .any(|t| body.contains(t))
        {
            readers.push(name);
        }
        for before in body.split('(') {
            let callee = before
                .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if let Some((callee, _)) = functions.get_key_value(callee) {
                callers.entry(callee).or_default().push(name);
                if callee != name {
                    file.called.insert((*callee).to_owned());
                }
            }
        }
    }
    // Their callers too.
    while let Some(name) = readers.pop() {
        if file.inputs.insert(name.to_owned()) {
            readers.extend(callers.get(name).into_iter().flatten());
        }
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "preproc_def" => {
                let (Some(name), Some(value)) = (
                    node.child_by_field_name("name").map(text),
                    node.child_by_field_name("value").map(text),
                ) else {
                    continue;
                };
                if is_plain_ident(&value) {
                    // `#define SHA1_Update sha1_update`: a local wrapper would hide the library call.
                    if !functions.contains_key(&value) {
                        file.aliases.insert(name, value);
                    }
                } else if value.trim_start_matches('L').starts_with('"')
                    && value.matches('"').count() == 2
                {
                    if let Some(literal) = parse_poly_string(value.trim_start_matches('L')) {
                        constants.insert(name, literal);
                    }
                }
            }
            "declaration" => {
                for d in node.children_by_field_name("declarator", &mut node.walk()) {
                    let Some(name) = extract_c_declarator_ident(d, bytes) else {
                        continue;
                    };
                    let configured = ["->set", ".set", "->getDomConfig", ".getDomConfig"]
                        .iter()
                        .any(|call| source.contains(&format!("{name}{call}")));
                    let creates = d
                        .child_by_field_name("value")
                        .is_some_and(|v| creates_xml_parser(&text(v), source));
                    if creates && !configured {
                        file.open_parsers.insert(name.clone());
                    }
                    file.globals.insert(name);
                }
            }
            "type_definition"
                if node
                    .child_by_field_name("type")
                    .is_some_and(|t| t.kind() == "union_specifier") =>
            {
                file.unions
                    .extend(node.child_by_field_name("declarator").map(text));
            }
            "union_specifier" => {
                file.unions
                    .extend(node.child_by_field_name("name").map(text));
            }
            "function_definition" | "class_specifier" | "struct_specifier" | "enum_specifier" => {}
            _ => stack.extend(node.named_children(&mut node.walk())),
        }
    }
    file
}

fn is_xerces_parser_type(ty: &str) -> bool {
    let ty = ty.trim().trim_start_matches("xercesc::");
    matches!(ty, "XercesDOMParser" | "SAXParser")
}

/// `new XercesDOMParser()`, `XMLReaderFactory::createXMLReader()`, `impl->createLSParser(..)`
fn creates_xml_parser(expr: &str, source: &str) -> bool {
    // POCO has its own `SAXParser`, which keeps external entities off.
    if source.contains("Poco") {
        return false;
    }
    let expr = expr.trim();
    let callee = expr.split('(').next().unwrap_or("").trim();
    callee
        .strip_prefix("new ")
        .is_some_and(is_xerces_parser_type)
        || callee.ends_with("::createXMLReader")
        || callee.ends_with("->createLSParser")
        || callee.ends_with(".createLSParser")
}

fn is_operator_input(value: &AbstractValue) -> bool {
    matches!(value, AbstractValue::Sanitized(m) if m & OPERATOR_INPUT != 0)
}

fn operator_input() -> AbstractValue {
    AbstractValue::Sanitized(OPERATOR_INPUT)
}

/// The value once it is only part of a longer text.
fn as_part(value: AbstractValue) -> AbstractValue {
    match value {
        AbstractValue::Sanitized(OPERATOR_INPUT) => AbstractValue::Tainted,
        AbstractValue::Sanitized(m) => AbstractValue::Sanitized(m & !OPERATOR_INPUT),
        other => other,
    }
}

/// `joined`, the value of `left + right`, without the operator mark when `right` follows other text.
pub(super) fn after_concat(
    left: &AbstractValue,
    right: &AbstractValue,
    joined: AbstractValue,
) -> AbstractValue {
    let first = matches!(left, AbstractValue::ConstStr(s) if s.is_empty());
    if is_operator_input(right) && !first {
        as_part(joined)
    } else {
        joined
    }
}

fn append(left: &AbstractValue, right: &AbstractValue) -> AbstractValue {
    after_concat(left, right, eval_binary("+", left, right))
}

/// Arguments of a file, program or URL call without the values the operator chose as a whole.
pub(super) fn without_operator_choice(cwe: &str, args: &[AbstractValue]) -> Vec<AbstractValue> {
    let by_design = matches!(cwe, "CWE-22" | "CWE-78" | "CWE-94" | "CWE-918");
    args.iter()
        .map(|v| {
            if by_design && is_operator_input(v) {
                AbstractValue::Unknown
            } else {
                v.clone()
            }
        })
        .collect()
}

/// The conversions of a `printf`/`scanf` format, with the literal text before each one:
/// `("ls ", 's', 1)` takes one argument. `*` widths take one more.
fn conversions(fmt: &str, scan: bool) -> (Vec<(String, char, usize)>, String) {
    let mut out = Vec::new();
    let mut literal = String::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            literal.push(c);
            continue;
        }
        if chars.peek() == Some(&'%') {
            chars.next();
            literal.push('%');
            continue;
        }
        let mut takes = 1;
        let mut kind = ' ';
        while let Some(c) = chars.next() {
            match c {
                '*' if scan => takes = 0,
                '*' => takes += 1,
                '0'..='9'
                | '-'
                | '+'
                | ' '
                | '#'
                | '.'
                | '\''
                | 'l'
                | 'h'
                | 'z'
                | 'j'
                | 't'
                | 'q'
                | 'L'
                | 'm'
                | 'w' => {}
                '[' => {
                    // A leading `]` (or `^]`) belongs to the set.
                    let mut first = true;
                    for c in chars.by_ref() {
                        if c == ']' && !first {
                            break;
                        }
                        first = first && c == '^';
                    }
                    kind = 's';
                    break;
                }
                other => {
                    kind = other;
                    break;
                }
            }
        }
        out.push((std::mem::take(&mut literal), kind, takes));
    }
    (out, literal)
}

/// The text `printf`-style formatting builds.
fn formatted(fmt: &AbstractValue, args: &[AbstractValue]) -> AbstractValue {
    let AbstractValue::ConstStr(fmt) = fmt else {
        if fmt.is_any_tainted() {
            return AbstractValue::Tainted;
        }
        return args
            .iter()
            .filter(|v| v.is_any_tainted())
            .fold(AbstractValue::Unknown, |acc, v| append(&acc, v));
    };
    let (parts, rest) = conversions(fmt, false);
    let mut built = AbstractValue::ConstStr(String::new());
    let mut next = 0;
    for (literal, kind, takes) in parts {
        built = append(&built, &AbstractValue::ConstStr(literal));
        next += takes;
        let value = args.get(next.wrapping_sub(1));
        built = match (kind, value) {
            ('s' | 'S', Some(v)) => append(&built, v),
            ('s' | 'S', None) => append(&built, &AbstractValue::Unknown),
            // Numbers, characters and addresses.
            _ => append(&built, &AbstractValue::Clean),
        };
    }
    append(&built, &AbstractValue::ConstStr(rest))
}

/// Position of the format in the `printf` family.
fn format_position(name: &str) -> Option<usize> {
    Some(match name {
        "printf" | "vprintf" | "wprintf" | "vwprintf" | "warn" | "warnx" | "vwarn" | "vwarnx"
        | "g_print" | "g_printerr" | "printk" => 0,
        "fprintf" | "vfprintf" | "fwprintf" | "vfwprintf" | "sprintf" | "vsprintf" | "dprintf"
        | "vdprintf" | "syslog" | "vsyslog" | "err" | "errx" | "verr" | "verrx" | "asprintf"
        | "vasprintf" | "wsprintfA" | "wsprintfW" => 1,
        "snprintf" | "vsnprintf" | "_snprintf" | "_vsnprintf" | "swprintf" | "vswprintf"
        | "_snwprintf" | "_vsnwprintf" | "g_snprintf" => 2,
        _ => return None,
    })
}

/// `strcpy`-like calls: destination, first source and whether they append.
fn copy_call(name: &str, args: usize) -> Option<(usize, usize, bool)> {
    Some(match name {
        "strcpy" | "strncpy" | "strlcpy" | "stpcpy" | "stpncpy" | "wcscpy" | "wcsncpy"
        | "_mbscpy" | "lstrcpyA" | "lstrcpyW" | "lstrcpy" | "memcpy" | "memmove" | "mempcpy"
        | "g_strlcpy" => (0, 1, false),
        "strcat" | "strncat" | "strlcat" | "wcscat" | "wcsncat" | "_mbscat" | "lstrcatA"
        | "lstrcatW" | "lstrcat" | "g_strlcat" => (0, 1, true),
        "strcpy_s" | "wcscpy_s" | "strncpy_s" | "wcsncpy_s" if args > 2 => (0, 2, false),
        "strcat_s" | "wcscat_s" | "strncat_s" | "wcsncat_s" if args > 2 => (0, 2, true),
        "memcpy_s" | "memmove_s" => (0, 2, false),
        "bcopy" => (1, 0, false),
        _ => return None,
    })
}

/// Free functions whose result is (part of) the text they are given.
fn returns_its_text(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    if ["unescape", "decode"].iter().any(|t| l.contains(t)) {
        return true;
    }
    if [
        "len", "cmp", "escape", "encode", "quot", "saniti", "valid", "clean", "spn", "hash", "tol",
        "toul", "tod", "error", "search",
    ]
    .iter()
    .any(|t| l.contains(t))
    {
        return false;
    }
    [
        "dup",
        "str",
        "trim",
        "cat",
        "copy",
        "format",
        "lower",
        "upper",
        "join",
        "basename",
        "dirname",
        "realpath",
        "index",
        "utf8",
        "wide",
        "canonical",
    ]
    .iter()
    .any(|t| l.contains(t))
}

/// Methods that hand out the same text in another type.
fn is_text_view(method: &str) -> bool {
    matches!(
        method,
        "c_str"
            | "data"
            | "str"
            | "string"
            | "native"
            | "toStdString"
            | "toUtf8"
            | "toLocal8Bit"
            | "toLatin1"
            | "constData"
    )
}

fn is_measure(method: &str) -> bool {
    matches!(
        method,
        "size"
            | "length"
            | "empty"
            | "find"
            | "rfind"
            | "find_first_of"
            | "find_last_of"
            | "compare"
            | "count"
            | "capacity"
            | "starts_with"
            | "ends_with"
            | "isEmpty"
    )
}

fn is_shell(program: &str) -> bool {
    let p = program.trim().trim_matches('"');
    let name = p.rsplit(['/', '\\']).next().unwrap_or(p);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    matches!(
        name,
        "sh" | "bash" | "dash" | "ash" | "ksh" | "zsh" | "csh" | "tcsh" | "cmd" | "powershell"
    )
}

/// The `exec` family starts one program without a shell, so only a chosen program or the script of
/// `sh -c` is command injection.
fn exec_is_harmless(name: &str, args: &[AbstractValue], fn_text: &str, has_flag: bool) -> bool {
    let (program, list) = match name {
        "execl" | "execlp" | "execle" | "_execl" | "_execlp" | "_execle" | "_wexecl"
        | "_wexeclp" | "_wexecle" => (0, true),
        "execv" | "execvp" | "execve" | "execvpe" | "_execv" | "_execvp" | "_execve"
        | "_wexecv" | "_wexecvp" | "_wexecve" => (0, false),
        "_spawnl" | "_spawnlp" | "_wspawnl" | "_wspawnlp" => (1, true),
        "_spawnv" | "_spawnvp" | "_wspawnv" | "_wspawnvp" => (1, false),
        "posix_spawn" | "posix_spawnp" => (1, false),
        _ => return false,
    };
    let chosen = |i: usize| {
        args.get(i)
            .is_some_and(|v| v.is_tainted_for(CWE_MASK_CMDI) && !is_operator_input(v))
    };
    let literal = |v: &AbstractValue| v.as_const_str().unwrap_or_default();
    let shell = args.get(program).is_some_and(|v| is_shell(&literal(v)));
    if list {
        let flag = args
            .iter()
            .position(|v| matches!(literal(v).as_str(), "-c" | "/c" | "/C"));
        return !chosen(program) && !(shell && flag.is_some_and(|i| chosen(i + 1)));
    }
    // `execv(args[0], args)` mixes the program with its arguments.
    let argv = args.len().saturating_sub(1).min(program + 1);
    let scripted = (has_flag || fn_text.contains("\"-c\"")) && (shell || fn_text.contains("sh\""));
    !(scripted && (program + 1..args.len()).any(chosen)) && !(chosen(program) && !chosen(argv))
}

impl<'a> PolyEvaluator<'a> {
    pub(super) fn is_c(&self) -> bool {
        is_c(self.lang)
    }

    /// Program arguments and file-level parsers, before a function body runs.
    pub(super) fn seed_c_function(&mut self, fn_node: Node<'a>, env: &mut Env) {
        for name in &self.file_ctx.c.open_parsers {
            env.vars
                .insert(format!("{name}#xml"), AbstractValue::ConstBool(false));
        }
        let Some(declarator) = fn_node.child_by_field_name("declarator") else {
            return;
        };
        let Some(name) = extract_c_declarator_ident(declarator, self.source.as_bytes()) else {
            return;
        };
        self.note_c_param_types(fn_node);
        let position = match name.as_str() {
            "main" | "wmain" | "_tmain" => 1,
            "WinMain" | "wWinMain" | "_tWinMain" => 2,
            _ => usize::MAX,
        };
        if let Some((param, _)) = self.c_params(fn_node).into_iter().nth(position) {
            env.vars.insert(param.clone(), operator_input());
            self.c.argv = Some(param);
        } else if !self.in_helper()
            && self.taint_calls.is_none()
            && !self.c_is_static_fn(fn_node)
            && !self.file_ctx.c.called.contains(&name)
            && !self.file_ctx.c.inputs.contains(&name)
            && !self.c_has_http_request_param(fn_node)
        {
            // Standalone exported C / C++ API functions taking string parameters (`const char *`,
            // `const wchar_t *`, `std::string`, `std::string_view`) receive caller-supplied text.
            // Marking them as `operator_input()` catches memory safety (strcpy/sprintf/format
            // string), SQLi, and joined CMDi/path traversal while keeping whole-path helpers
            // (`open_file(const char *path)`) FP-free.
            for param in self.c_input_string_params(fn_node) {
                env.vars.entry(param).or_insert_with(operator_input);
            }
        }
        self.c.stack.push(name);
    }

    fn c_is_static_fn(&self, fn_node: Node<'a>) -> bool {
        let mut c = fn_node.walk();
        let found = fn_node
            .children(&mut c)
            .any(|ch| ch.kind() == "storage_class_specifier" && self.text(ch).trim() == "static");
        found
    }

    fn c_has_http_request_param(&self, fn_node: Node<'a>) -> bool {
        let Some(list) = self.c_param_list(fn_node) else {
            return false;
        };
        let txt = self.text(list).to_ascii_lowercase();
        txt.contains("request") || txt.contains("httpreq") || txt.contains("crow::req")
    }

    /// Input string parameters (`const char *`, `const wchar_t *`, `std::string`, `std::string_view`,
    /// `std::wstring`) excluding mutable output buffers (`char *buf`), handles (`sqlite3 *`), and
    /// the format parameter immediately preceding `...` in variadic `printf`-style wrapper functions.
    fn c_input_string_params(&self, fn_node: Node<'a>) -> Vec<String> {
        let Some(list) = self.c_param_list(fn_node) else {
            return Vec::new();
        };
        let params: Vec<Node<'a>> = list.named_children(&mut list.walk()).collect();
        let variadic_pos = params
            .iter()
            .position(|p| p.kind() == "variadic_parameter" || self.text(*p).trim() == "...");
        let mut out = Vec::new();
        for (idx, p) in params.into_iter().enumerate() {
            if variadic_pos.is_some_and(|vpos| idx + 1 == vpos) {
                continue;
            }
            if !p.kind().contains("parameter_declaration") {
                continue;
            }
            let raw = self.text(p).trim();
            let Some(ty_n) = p.child_by_field_name("type") else {
                continue;
            };
            let Some(decl_n) = p.child_by_field_name("declarator") else {
                continue;
            };
            let Some(name) = extract_c_declarator_ident(decl_n, self.source.as_bytes()) else {
                continue;
            };
            let ty = self.text(ty_n).trim();
            let is_const_char_ptr = raw.contains("const")
                && matches!(ty, "char" | "wchar_t")
                && !raw.contains("unsigned")
                && matches!(decl_n.kind(), "pointer_declarator" | "array_declarator");
            let is_cpp_string = matches!(
                ty.rsplit("::").next().unwrap_or(ty),
                "string" | "wstring" | "string_view" | "wstring_view" | "QString"
            );
            if is_const_char_ptr || is_cpp_string {
                out.push(name);
            }
        }
        out
    }

    /// `w.exec1` as `work.exec1` when `w` is a `pqxx::work`: the catalog knows receivers by name.
    pub(super) fn c_typed_callee(&self, func_txt: &str) -> Option<String> {
        let (recv, method) = split_callee(func_txt);
        let ty = self.var_types.get(recv.trim())?;
        let ty = ty.trim_end_matches(['*', '[', ']', ' ', '&']);
        // `std::unique_ptr<sql::Statement>`
        let ty = ty
            .rsplit('<')
            .next()
            .unwrap_or(ty)
            .trim_end_matches(['>', ' ', '*']);
        let short = ty.rsplit("::").next().unwrap_or(ty).trim();
        is_plain_ident(short).then(|| format!("{short}.{method}"))
    }

    fn note_c_param_types(&mut self, fn_node: Node<'a>) {
        let Some(list) = self.c_param_list(fn_node) else {
            return;
        };
        for p in list.named_children(&mut list.walk()) {
            let (Some(ty), Some(d)) = (
                p.child_by_field_name("type"),
                p.child_by_field_name("declarator"),
            ) else {
                continue;
            };
            if let Some(name) = extract_c_declarator_ident(d, self.source.as_bytes()) {
                let pointer = if d.kind() == "identifier" { "" } else { "*" };
                self.var_types
                    .insert(name, format!("{}{pointer}", self.text(ty).trim()));
            }
        }
    }

    fn c_param_list(&self, fn_node: Node<'a>) -> Option<Node<'a>> {
        let mut node = fn_node.child_by_field_name("declarator")?;
        for _ in 0..8 {
            if node.kind() == "function_declarator" {
                return node.child_by_field_name("parameters");
            }
            node = node
                .child_by_field_name("declarator")
                .or_else(|| node.named_child(0))?;
        }
        None
    }

    /// Parameter names, and whether each is a C++ reference.
    fn c_params(&self, fn_node: Node<'a>) -> Vec<(String, bool)> {
        let Some(list) = self.c_param_list(fn_node) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for p in list.named_children(&mut list.walk()) {
            if !p.kind().contains("parameter_declaration") {
                continue;
            }
            let d = p.child_by_field_name("declarator");
            let name = d
                .and_then(|d| extract_c_declarator_ident(d, self.source.as_bytes()))
                .unwrap_or_default();
            out.push((name, d.is_some_and(|d| d.kind() == "reference_declarator")));
        }
        out
    }

    /// The variable an argument writes to: `buf`, `buf + n`, `&buf[n]`, `(char *)buf`, `&line`, and
    /// whether the write starts at its beginning.
    fn c_target(&self, mut node: Node<'a>) -> Option<(&'a str, bool)> {
        let mut whole = true;
        for _ in 0..12 {
            node = match node.kind() {
                "identifier" => return Some((self.text(node), whole)),
                "binary_expression" => {
                    whole = false;
                    node.child_by_field_name("left")?
                }
                "subscript_expression" => {
                    let index = node
                        .child_by_field_name("index")
                        .or_else(|| node.child_by_field_name("indices"))
                        .map_or("", |n| self.text(n));
                    whole &= index.trim_matches(['[', ']']) == "0";
                    node.child_by_field_name("argument")
                        .or_else(|| node.named_child(0))?
                }
                "cast_expression" => node.child_by_field_name("value")?,
                "pointer_expression" => node.child_by_field_name("argument")?,
                "parenthesized_expression" => node.named_child(0)?,
                _ => return None,
            };
        }
        None
    }

    /// The array or parser behind a pointer, or the name itself.
    fn c_root<'s>(&'s self, name: &'s str) -> &'s str {
        self.c.points_to.get(name).map_or(name, String::as_str)
    }

    /// Stores text in a variable, and in every pointer to the same array.
    fn c_store(&mut self, name: &str, value: AbstractValue, env: &mut Env) {
        let root = self.c_root(name).to_owned();
        let mut names = vec![root.clone()];
        names.extend(
            self.c
                .points_to
                .iter()
                .filter(|(_, target)| **target == root)
                .map(|(pointer, _)| pointer.clone()),
        );
        for name in names {
            env.normalized_vars.remove(&name);
            env.validated_url_vars.remove(&name);
            env.forget_checks(&name);
            self.safe_path_bases.remove(&name);
            self.fixed_host_url_vars.remove(&name);
            env.vars.insert(name, value.clone());
        }
    }

    fn c_is_number(&self, name: &str) -> bool {
        self.var_types
            .get(name)
            .is_some_and(|ty| is_numeric_cpp_type(ty))
    }

    /// Input that `fgets` and friends read: standard input is data, another file is one the
    /// operator set up.
    fn c_stream_input(&self, stream: Option<&&str>) -> AbstractValue {
        if stream.is_some_and(|s| matches!(s.trim(), "stdin" | "0" | "STDIN_FILENO")) {
            AbstractValue::Tainted
        } else {
            operator_input()
        }
    }

    /// Runs library calls that move text and same-file helpers. Returns the result of a call it knows.
    pub(super) fn eval_c_call(
        &mut self,
        func_txt: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        raw_args: &[&str],
        line: u64,
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let nodes: Vec<Node<'a>> = arg_list
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        self.c_parser_call(func_txt, &nodes, args, line, env);
        let Some(name) = free_name(func_txt) else {
            let (_, method) = split_callee(func_txt);
            return is_measure(method).then_some(AbstractValue::Unknown);
        };
        self.check_c_output(name, args, raw_args, line);
        self.check_c_crypto(name, args, raw_args, line);
        self.check_c_memory_safety(name, args, raw_args, line);
        let shadowed = self.file_ctx.defined_fns.contains(name);
        if !shadowed {
            if let Some(result) = self.c_library_call(name, &nodes, args, raw_args, env) {
                return Some(result);
            }
        }
        self.inline_c_helper(name, &nodes, args, env)
    }

    fn c_library_call(
        &mut self,
        name: &str,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
        raw_args: &[&str],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let arg = |i: usize| args.get(i).cloned().unwrap_or(AbstractValue::Unknown);
        let node = |i: usize| nodes.get(i).copied();
        // Takes `const char *`: the text stays as it was.
        if matches!(name, "strlen" | "strnlen" | "wcslen") {
            return Some(AbstractValue::Unknown);
        }
        // 1. Input.
        let filled = match name {
            "gets" | "gets_s" | "_getws" => Some((0, AbstractValue::Tainted)),
            "fgets" | "fgetws" => Some((0, self.c_stream_input(raw_args.get(2)))),
            "fread" => Some((0, self.c_stream_input(raw_args.get(3)))),
            "read" | "_read" | "pread" => {
                // A descriptor this function opened is a file.
                let opened = self.fn_text.contains("open(") || self.fn_text.contains("open (");
                let value = if opened {
                    self.c_stream_input(raw_args.first())
                } else {
                    AbstractValue::Tainted
                };
                Some((1, value))
            }
            "recv" | "recvfrom" | "SSL_read" | "BIO_read" | "gnutls_record_recv" => {
                Some((1, AbstractValue::Tainted))
            }
            "getline" | "getdelim" if raw_args.first().is_some_and(|r| r.starts_with('&')) => {
                Some((0, self.c_stream_input(raw_args.last())))
            }
            "getline" => {
                let stream = raw_args.first().map_or("", |r| r.trim());
                let value = if matches!(stream, "std::cin" | "cin" | "std::wcin" | "wcin") {
                    AbstractValue::Tainted
                } else if arg(0).is_any_tainted() {
                    arg(0)
                } else if self
                    .var_types
                    .get(stream)
                    .is_some_and(|t| t.contains("fstream"))
                {
                    operator_input()
                } else {
                    AbstractValue::Unknown
                };
                Some((1, value))
            }
            _ => None,
        };
        if let Some((i, value)) = filled {
            if let Some((target, _)) = node(i).and_then(|n| self.c_target(n)) {
                // `fgets(buf + n, ..)` adds to what is there.
                let whole = node(i).and_then(|n| self.c_target(n)).is_some_and(|t| t.1);
                let value = if whole {
                    value.clone()
                } else {
                    append(&env.get_var(target), &value)
                };
                self.c_store(target, value, env);
            }
            return Some(match name {
                "gets" | "gets_s" | "_getws" | "fgets" | "fgetws" => value,
                _ => AbstractValue::Unknown,
            });
        }
        let scan = match name {
            "scanf" | "wscanf" => Some((0, AbstractValue::Tainted)),
            "fscanf" | "fwscanf" => Some((1, self.c_stream_input(raw_args.first()))),
            "sscanf" | "swscanf" => Some((1, arg(0))),
            _ => None,
        };
        if let Some((fmt, value)) = scan {
            if let (AbstractValue::ConstStr(fmt_text), true) = (arg(fmt), value.is_any_tainted()) {
                let mut next = fmt + 1;
                for (_, kind, takes) in conversions(&fmt_text, true).0 {
                    if kind == 's' && takes == 1 {
                        if let Some((target, _)) = node(next).and_then(|n| self.c_target(n)) {
                            self.c_store(target, value.clone(), env);
                        }
                    } else if matches!(kind, 'd' | 'i' | 'u' | 'x' | 'X' | 'o') && takes == 1 {
                        if let Some((target, _)) = node(next).and_then(|n| self.c_target(n)) {
                            self.c.tainted_ints.insert(target.to_owned());
                        }
                    }
                    next += takes;
                }
            }
            return Some(AbstractValue::Unknown);
        }
        if matches!(name, "getenv" | "secure_getenv" | "_wgetenv") {
            let var = raw_args.first().map_or("", |r| r.trim());
            let var = var.trim_start_matches('L').trim_matches('"');
            if super::super::frameworks::c_cpp::is_c_source_call(name, name, raw_args) {
                return Some(AbstractValue::Tainted);
            }
            return Some(if SESSION_VARS.contains(&var) || var.starts_with("XDG_") {
                AbstractValue::Unknown
            } else {
                operator_input()
            });
        }
        // 2. Building text.
        if let Some((dst, src, appends)) = copy_call(name, args.len()) {
            let source = arg(src);
            if let Some((target, whole)) = node(dst).and_then(|n| self.c_target(n)) {
                let value = if appends || !whole {
                    append(&env.get_var(target), &source)
                } else {
                    source
                };
                self.c_store(target, value.clone(), env);
                return Some(value);
            }
            return Some(source);
        }
        let printed = match name {
            "sprintf" | "wsprintfA" | "wsprintfW" | "asprintf" => Some((true, 1)),
            "snprintf" | "_snprintf" | "swprintf" | "_snwprintf" | "g_snprintf" => Some((true, 2)),
            "sprintf_s" => Some((
                true,
                if matches!(arg(1), AbstractValue::ConstStr(_)) {
                    1
                } else {
                    2
                },
            )),
            "g_strdup_printf" | "xasprintf" => Some((false, 0)),
            _ => None,
        };
        if let Some((into_buffer, fmt)) = printed {
            let value = formatted(&arg(fmt), args.get(fmt + 1..).unwrap_or(&[]));
            if !into_buffer {
                return Some(value);
            }
            if let Some((target, whole)) = node(0).and_then(|n| self.c_target(n)) {
                let value = if whole {
                    value
                } else {
                    append(&env.get_var(target), &value)
                };
                self.c_store(target, value, env);
            }
            return Some(AbstractValue::Unknown);
        }
        match name {
            "memset" | "bzero" | "ZeroMemory" => {
                if name != "memset" || raw_args.get(1).is_some_and(|v| matches!(*v, "0" | "'\\0'"))
                {
                    if let Some((target, true)) = node(0).and_then(|n| self.c_target(n)) {
                        self.c_store(target, AbstractValue::ConstStr(String::new()), env);
                    }
                }
                Some(AbstractValue::Unknown)
            }
            "realpath" | "_fullpath" => {
                let (dst, src) = if name == "realpath" { (1, 0) } else { (0, 1) };
                if let Some((target, true)) = node(dst).and_then(|n| self.c_target(n)) {
                    self.c_store(target, arg(src), env);
                    env.normalized_vars.insert(target.to_owned());
                }
                Some(arg(src))
            }
            "to_string" | "to_wstring" => Some(AbstractValue::Unknown),
            "move" | "forward" if args.len() == 1 => Some(arg(0)),
            _ => None,
        }
    }

    /// Input used as a `printf` format, and web pages written to standard output.
    fn check_c_output(&mut self, name: &str, args: &[AbstractValue], raw: &[&str], line: u64) {
        if self.file_ctx.defined_fns.contains(name) {
            return;
        }
        let fmt = format_position(name);
        if fmt.is_some_and(|i| args.get(i).is_some_and(AbstractValue::is_any_tainted)) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-134",
                rule_id: "otto.verifier.c.format-string",
                message: "Untrusted text is used as a printf-style format string.",
            });
        }
        let bits = match name {
            "EVP_PKEY_CTX_set_rsa_keygen_bits"
            | "EVP_PKEY_CTX_set_dsa_paramgen_bits"
            | "EVP_PKEY_CTX_set_dh_paramgen_prime_len"
            | "RSA_generate_key_ex"
            | "DSA_generate_parameters_ex"
            | "DH_generate_parameters_ex" => args.get(1),
            "RSA_generate_key" => args.first(),
            _ => None,
        };
        if matches!(bits, Some(AbstractValue::ConstInt(n)) if (1..2048).contains(n)) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-326",
                rule_id: "otto.verifier.c.weak-key-size",
                message: "RSA/DSA/DH key is shorter than 2048 bits.",
            });
        }
        if !self.file_ctx.c.prints_html {
            return;
        }
        let stdout = |i: usize| raw.get(i).is_some_and(|r| r.trim() == "stdout");
        let written = match name {
            "puts" => args.first().cloned(),
            "fputs" if stdout(1) => args.first().cloned(),
            "fwrite" if stdout(3) => args.first().cloned(),
            "printf" => args.split_first().map(|(f, rest)| formatted(f, rest)),
            "fprintf" if stdout(0) => args.get(1).map(|f| formatted(f, &args[2..])),
            _ => None,
        };
        if let Some(value) = written {
            self.note_c_html(&value, line);
        }
    }

    pub(super) fn note_c_html(&mut self, value: &AbstractValue, line: u64) {
        if self.file_ctx.c.prints_html
            && value.is_tainted_for(CWE_MASK_XSS)
            && !is_operator_input(value)
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-79",
                rule_id: "otto.verifier.c.cgi-xss",
                message: "Request data is printed into a CGI response without HTML escaping.",
            });
        }
    }

    /// Whether a matched sink cannot be reached the way its rule describes.
    pub(super) fn c_hit_is_harmless(
        &self,
        hit: &FrameworkSinkHit,
        func_txt: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
    ) -> bool {
        let Some(name) = free_name(func_txt) else {
            return false;
        };
        if hit.cwe == "CWE-78" {
            // `#define RUN_FLAG "/c"`
            let has_flag = self.file_ctx.constants.iter().any(|(macro_name, value)| {
                matches!(value.as_str(), "-c" | "/c" | "/C") && self.fn_text.contains(macro_name)
            });
            return exec_is_harmless(name, args, self.fn_text, has_flag);
        }
        if hit.cwe != "CWE-120"
            || hit.scope == super::super::frameworks::SinkArgScope::Unconditional
        {
            return false;
        }
        // The copy overflows an array or constant-size heap buffer, unless the length was bounded.
        let fixed = raw_args.first().is_some_and(|dst| {
            let d = dst.trim();
            self.var_types.get(d).is_some_and(|ty| ty.ends_with("[]"))
                || self.c.fixed_buffers.contains(d)
        });
        let measured = raw_args.iter().skip(1).any(|src| {
            let s = src.trim();
            is_plain_ident(s)
                && ["strlen", "strnlen", "wcslen"].iter().any(|f| {
                    let call = format!("{f}({s})");
                    self.fn_text.lines().any(|l| {
                        l.contains(&call)
                            && (l.contains('<')
                                || l.contains('>')
                                || l.contains("malloc(")
                                || l.contains("calloc(")
                                || l.contains("realloc("))
                    })
                })
        });
        !fixed || measured
    }

    /// Checks `memcpy`/`memmove` with untrusted length into a fixed buffer (CWE-120) and
    /// unchecked integer arithmetic on untrusted sizes before `malloc`/`calloc`/`realloc` (CWE-190).
    fn check_c_memory_safety(
        &mut self,
        name: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
        line: u64,
    ) {
        if self.file_ctx.defined_fns.contains(name) {
            return;
        }
        let expr_uses_tainted_int = |expr: &str| -> bool {
            self.c.tainted_ints.iter().any(|var| {
                expr.match_indices(var.as_str()).any(|(at, _)| {
                    !expr[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                        && !expr[at + var.len()..]
                            .starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        };
        let has_size_bound_for = |expr: &str, allow_sizeof_bound: bool| -> bool {
            if (allow_sizeof_bound && expr.contains("sizeof"))
                || expr.contains("min(")
                || expr.contains("MIN(")
            {
                return true;
            }
            let vars: Vec<&str> = self
                .c
                .tainted_ints
                .iter()
                .map(String::as_str)
                .filter(|v| expr.contains(v))
                .collect();
            let has_builtin = self.fn_text.contains("__builtin_mul_overflow")
                || self.fn_text.contains("__builtin_add_overflow")
                || self.fn_text.contains("SIZE_MAX")
                || self.fn_text.contains("INT_MAX")
                || self.fn_text.contains("UINT_MAX")
                || self.fn_text.contains("MAX_");
            if has_builtin {
                return true;
            }
            let check_ident = |ident: &str| {
                self.fn_text.lines().any(|l| {
                    let t = l.trim();
                    (t.starts_with("if") || t.contains('?'))
                        && t.contains(ident)
                        && (t.contains('<') || t.contains('>'))
                })
            };
            if vars.is_empty() {
                let trim = expr.trim();
                is_plain_ident(trim) && check_ident(trim)
            } else {
                vars.iter().any(|v| check_ident(v))
            }
        };
        match name {
            "memcpy" | "memmove" => {
                let Some(dst_raw) = raw_args.first().map(|s| s.trim()) else {
                    return;
                };
                let Some(len_raw) = raw_args.get(2).map(|s| s.trim()) else {
                    return;
                };
                let dst_fixed = self
                    .var_types
                    .get(dst_raw)
                    .is_some_and(|ty| ty.ends_with("[]"))
                    || self.c.fixed_buffers.contains(dst_raw);
                let len_tainted = args.get(2).is_some_and(AbstractValue::is_any_tainted)
                    || expr_uses_tainted_int(len_raw)
                    || (len_raw.contains("strlen(")
                        && args.get(1).is_some_and(AbstractValue::is_any_tainted));
                if dst_fixed && len_tainted && !has_size_bound_for(len_raw, true) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-120",
                        rule_id: "otto.verifier.c.buffer-overflow",
                        message: "Untrusted length passed to memcpy/memmove on a fixed-size buffer without bounds check.",
                    });
                }
            }
            "malloc" | "realloc" | "calloc" => {
                let size_idx = if name == "realloc" { 1 } else { 0 };
                let Some(size_raw) = raw_args.get(size_idx).map(|s| s.trim()) else {
                    return;
                };
                let has_arith =
                    size_raw.contains('*') || (name != "calloc" && size_raw.contains('+'));
                if !has_arith {
                    return;
                }
                let tainted = args
                    .get(size_idx)
                    .is_some_and(AbstractValue::is_any_tainted)
                    || expr_uses_tainted_int(size_raw);
                if tainted && !has_size_bound_for(size_raw, false) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-190",
                        rule_id: "otto.verifier.c.integer-overflow",
                        message: "Unchecked integer arithmetic on untrusted size before heap allocation (integer overflow).",
                    });
                }
            }
            _ => {}
        }
    }

    /// Runs the body of `callee` with `inner` as its variables. Returns what it returned and
    /// whether it ran to its end.
    pub(super) fn run_helper(
        &mut self,
        name: &str,
        callee: Node<'a>,
        body: Node<'a>,
        inner: &mut Env,
    ) -> (Option<AbstractValue>, bool) {
        self.c.inlined += 1;
        let var_types = std::mem::take(&mut self.var_types);
        let points_to = std::mem::take(&mut self.c.points_to);
        let other_names = std::mem::take(&mut self.c.other_names);
        let safe_path_bases = std::mem::take(&mut self.safe_path_bases);
        let fixed_host_url_vars = std::mem::take(&mut self.fixed_host_url_vars);
        let outer = (self.fn_text, self.branch_depth, self.in_loop_depth);
        let before = (self.steps, self.budget_exhausted, self.analysis.incomplete);
        let pruned = self.analysis.pruned_ranges.len();
        self.fn_text = self.text(callee);
        self.branch_depth = 0;
        self.in_loop_depth = 0;
        self.steps = MAX_POLY_STEPS - INLINE_STEPS;
        self.c.stack.push(name.to_owned());
        self.c.returned.push((None, None));

        if self.is_c() {
            self.note_c_param_types(callee);
        } else {
            self.note_cs_types(callee);
        }
        self.exec_fn_body(body, inner);

        let (value, at_return) = self.c.returned.pop().unwrap_or_default();
        self.c.stack.pop();
        let finished = !self.budget_exhausted;
        (self.fn_text, self.branch_depth, self.in_loop_depth) = outer;
        (self.steps, self.budget_exhausted, self.analysis.incomplete) = before;
        self.analysis.pruned_ranges.truncate(pruned);
        self.var_types = var_types;
        self.c.points_to = points_to;
        self.c.other_names = other_names;
        self.safe_path_bases = safe_path_bases;
        self.fixed_host_url_vars = fixed_host_url_vars;
        if let Some(at_return) = at_return {
            *inner = inner.join(&at_return);
        }
        (value, finished)
    }

    /// Whether `name` may be run from here.
    pub(super) fn can_inline(&self, name: &str) -> bool {
        self.c.stack.len() <= MAX_INLINE_DEPTH
            && self.c.inlined < MAX_INLINE_CALLS
            && !self.c.stack.iter().any(|f| f == name)
    }

    /// Whether the code being run belongs to a helper, not to the function under analysis.
    pub(super) fn in_helper(&self) -> bool {
        !self.c.returned.is_empty()
    }

    /// Runs the body of a same-file function with the values of this call.
    fn inline_c_helper(
        &mut self,
        name: &str,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let callee = *self.c.functions?.get(name)?;
        let body = callee.child_by_field_name("body")?;
        if !self.can_inline(name) {
            return None;
        }
        let file = &self.file_ctx.c;
        let text = self.text(callee);
        let targets: Vec<Option<(&'a str, bool)>> =
            nodes.iter().map(|n| self.c_target(*n)).collect();
        let passes_parser = targets
            .iter()
            .flatten()
            .any(|(t, _)| env.vars.contains_key(&format!("{}#xml", self.c_root(t))));
        let sees_global = file.globals.iter().any(|g| {
            text.contains(g.as_str())
                && (env.vars.get(g).is_some_and(AbstractValue::is_any_tainted)
                    || env.vars.contains_key(&format!("{g}#xml")))
        });
        if !args.iter().any(AbstractValue::is_any_tainted)
            && !passes_parser
            && !sees_global
            && !file.inputs.contains(name)
        {
            return None;
        }
        let mut inner = Env::default();
        let shared: Vec<String> = file
            .globals
            .iter()
            .flat_map(|g| [g.clone(), format!("{g}#xml"), format!("{g}#refs")])
            .collect();
        for key in &shared {
            if let Some(v) = env.vars.get(key) {
                inner.vars.insert(key.clone(), v.clone());
            }
        }
        for (key, value) in &file_constants(self.file_ctx, text) {
            inner.vars.insert(key.clone(), value.clone());
        }
        let params = self.c_params(callee);
        for (i, (param, _)) in params.iter().enumerate() {
            if param.is_empty() {
                continue;
            }
            let value = args.get(i).cloned().unwrap_or(AbstractValue::Unknown);
            inner.vars.insert(param.clone(), value);
            for part in ["#xml", "#refs"] {
                let from = targets.get(i).copied().flatten();
                let state =
                    from.and_then(|(t, _)| env.vars.get(&format!("{}{part}", self.c_root(t))));
                if let Some(state) = state {
                    inner.vars.insert(format!("{param}{part}"), state.clone());
                }
            }
        }

        let (value, finished) = self.run_helper(name, callee, body, &mut inner);

        for key in shared {
            if let Some(v) = inner.vars.remove(&key) {
                env.vars.insert(key, v);
            }
        }
        for (i, (param, is_reference)) in params.iter().enumerate() {
            let Some((target, _)) = targets.get(i).copied().flatten() else {
                continue;
            };
            let root = self.c_root(target).to_owned();
            for part in ["#xml", "#refs"] {
                if let Some(state) = inner.vars.get(&format!("{param}{part}")) {
                    env.vars.insert(format!("{root}{part}"), state.clone());
                }
            }
            // A pointer the callee moved elsewhere says nothing about the caller's buffer.
            let moved = !is_reference && reassigns(body, param, self.source);
            let after = inner.get_var(param);
            if after.is_any_tainted() && !moved && args.get(i) != Some(&after) {
                self.c_store(target, after, env);
            }
        }
        match value {
            Some(v) if v.is_any_tainted() => Some(v),
            _ if finished => Some(AbstractValue::Unknown),
            _ => None,
        }
    }

    /// Remembers the value and the variables of a `return` inside an inlined call.
    pub(super) fn note_c_return(&mut self, value: Option<AbstractValue>, env: &Env) {
        let Some((result, at_return)) = self.c.returned.last_mut() else {
            return;
        };
        if let Some(value) = value {
            *result = Some(match result.take() {
                Some(earlier) => earlier.join(&value),
                None => value,
            });
        }
        *at_return = Some(match at_return.take() {
            Some(earlier) => earlier.join(env),
            None => env.clone(),
        });
    }

    /// The value of a call no rule knows. Unlike in other languages, a plain C function that takes
    /// input often returns a status, a length or a handle.
    pub(super) fn c_unknown_call(
        &self,
        func_txt: &str,
        mname: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
    ) -> AbstractValue {
        if is_text_view(mname) && args.is_empty() {
            return recv.clone();
        }
        if super::super::frameworks::c_cpp::is_c_path_normalizer(func_txt, mname) {
            if let Some(first) = args.first() {
                return first.clone();
            }
        }
        if free_name(func_txt).is_some_and(|name| !returns_its_text(name)) {
            return AbstractValue::Unknown;
        }
        let mut result = AbstractValue::ConstStr(String::new());
        for value in std::iter::once(recv).chain(args) {
            if value.is_unprotected() {
                result = append(&result, value);
            } else if !matches!(result, AbstractValue::Sanitized(_) | AbstractValue::Tainted)
                && !matches!(value, AbstractValue::Unknown)
            {
                // Other text comes first: `fmt::format("ls {}", dir)`.
                result = AbstractValue::Clean;
            }
        }
        if result.is_any_tainted() {
            result
        } else {
            AbstractValue::Unknown
        }
    }

    /// `argv[1]`, `buf[i]`
    pub(super) fn c_subscript(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let base = node.named_child(0);
        let value = base.map_or(AbstractValue::Unknown, |n| self.eval_expr(n, env));
        let mut index = "";
        let mut c = node.walk();
        for ch in node.named_children(&mut c).skip(1) {
            index = self.text(ch).trim_matches(['[', ']']).trim();
            let _ = self.eval_expr(ch, env);
        }
        // The program's own name.
        if index == "0" && base.map(|n| self.text(n)) == self.c.argv.as_deref() {
            return AbstractValue::Unknown;
        }
        if value.is_any_tainted() {
            value
        } else {
            AbstractValue::Unknown
        }
    }

    /// `line[n - 1] = 0` changes one character; the input around it stays.
    pub(super) fn c_keeps_text(&self, left: Node<'a>, env: &Env) -> bool {
        self.is_c()
            && left.kind() == "subscript_expression"
            && left
                .named_child(0)
                .is_some_and(|base| env.get_var(self.text(base)).is_any_tainted())
    }

    /// `optarg` and the libxml2 option names.
    pub(super) fn c_identifier(&self, name: &str, env: &Env) -> Option<AbstractValue> {
        if let Some(target) = self.c.other_names.get(name) {
            return env.vars.get(target).cloned();
        }
        if env.vars.contains_key(name) {
            return None;
        }
        if name == "optarg" {
            return Some(operator_input());
        }
        // `#define LAST_ARG data`
        if let Some(real) = self.file_ctx.c.aliases.get(name) {
            return env.vars.get(real).cloned();
        }
        name.starts_with("XML_PARSE_")
            .then(|| AbstractValue::ConstStr(name.to_owned()))
    }

    /// `cin >> name`, `in >> word`
    pub(super) fn c_extract(&mut self, left: Node<'a>, right: Node<'a>, env: &mut Env) {
        let mut stream = left;
        while stream.kind() == "binary_expression" {
            match stream.child_by_field_name("left") {
                Some(l) => stream = l,
                None => return,
            }
        }
        let name = self.text(stream).trim();
        let value = if matches!(name, "std::cin" | "cin" | "std::wcin" | "wcin") {
            AbstractValue::Tainted
        } else if env.get_var(name).is_any_tainted() {
            env.get_var(name)
        } else if self
            .var_types
            .get(name)
            .is_some_and(|t| t.contains("fstream"))
        {
            operator_input()
        } else {
            return;
        };
        if let Some((target, _)) = self.c_target(right) {
            if self.c_is_number(target) {
                if value.is_any_tainted() {
                    self.c.tainted_ints.insert(target.to_owned());
                }
            } else {
                self.c_store(target, value, env);
            }
        }
    }

    /// Declares every variable of a C / C++ declaration.
    pub(super) fn exec_c_declaration(&mut self, node: Node<'a>, env: &mut Env) {
        let ty = node
            .child_by_field_name("type")
            .map_or("", |n| self.text(n))
            .trim();
        let declarators: Vec<Node<'a>> = node
            .children_by_field_name("declarator", &mut node.walk())
            .collect();
        for d in declarators {
            let (target, value) = if d.kind() == "init_declarator" {
                (
                    d.child_by_field_name("declarator"),
                    d.child_by_field_name("value"),
                )
            } else {
                (Some(d), None)
            };
            let Some(target) = target else { continue };
            let name = extract_c_declarator_ident(target, self.source.as_bytes());
            let Some(name) = name.filter(|_| target.kind() != "structured_binding_declarator")
            else {
                if let Some(v) = value {
                    let _ = self.eval_expr(v, env);
                }
                self.havoc_pattern_identifiers(target, env);
                self.analysis.incomplete = true;
                continue;
            };
            let is_array = target.kind() == "array_declarator";
            if is_array {
                self.analysis.incomplete = true;
            }
            let is_plain = target.kind() == "identifier";
            self.note_c_other_name(target, value, env);
            let kind = if is_array && target.child_by_field_name("size").is_some() {
                format!("{ty}[]")
            } else if is_plain {
                ty.to_owned()
            } else {
                format!("{ty}*")
            };
            let constructor = value
                .filter(|v| matches!(v.kind(), "argument_list" | "initializer_list"))
                .filter(|_| self.lang == PolyLang::Cpp && is_plain);
            let result = if let Some(list) = constructor {
                let args = self.eval_arg_list(Some(list), env);
                let raw = self.raw_arg_texts(Some(list));
                self.construct(ty, &args, &raw, self.line_of(d), env)
            } else if target.kind() == "function_declarator" {
                // `std::ifstream in(path);` reads like a function taking a type named `path`.
                let Some(raw) = self.arguments_read_as_types(target, env) else {
                    self.var_types.insert(name, ty.to_owned());
                    continue;
                };
                let args: Vec<AbstractValue> = raw.iter().map(|a| env.get_var(a)).collect();
                self.construct(ty, &args, &raw, self.line_of(d), env)
            } else if let Some(v) = value {
                let text = self.text(v).replace(' ', "");
                let evaluated = self.eval_expr(v, env);
                if is_array && matches!(text.as_str(), "{0}" | "{}" | "{'\\0'}") {
                    AbstractValue::ConstStr(String::new())
                } else if evaluated.is_any_tainted() && is_plain && is_numeric_cpp_type(ty) {
                    AbstractValue::Unknown
                } else {
                    evaluated
                }
            } else {
                AbstractValue::Unknown
            };
            self.var_types.insert(name.clone(), kind);
            // Track fixed-size stack arrays (`char buf[64]`) and constant-size heap buffers (`malloc(64)`).
            if (is_array && target.child_by_field_name("size").is_some())
                || value.is_some_and(|v| self.is_const_heap_alloc(v))
            {
                self.c.fixed_buffers.insert(name.clone());
            } else {
                self.c.fixed_buffers.remove(&name);
            }
            // Track attacker-controlled integer values (`int n = atoi(req)`, `size_t sz = n * 4`).
            if is_plain && is_numeric_cpp_type(ty) {
                let rhs_txt = value.map_or("", |v| self.text(v));
                let from_tainted_parse = self.expr_parses_tainted_int(rhs_txt, env)
                    || self.expr_mentions_tainted_int(rhs_txt);
                if from_tainted_parse {
                    self.c.tainted_ints.insert(name.clone());
                } else {
                    self.c.tainted_ints.remove(&name);
                }
            }
            self.bind_var(env, name.clone(), result, value);
            self.note_c_binding(&name, value, env);
            if value.is_none_or(|v| v.kind() == "argument_list")
                && is_plain
                && is_xerces_parser_type(ty)
                && !self.source.contains("Poco")
            {
                env.vars
                    .insert(format!("{name}#xml"), AbstractValue::ConstBool(false));
            }
        }
    }

    fn arguments_read_as_types(&self, declarator: Node<'a>, env: &Env) -> Option<Vec<&'a str>> {
        let list = declarator.child_by_field_name("parameters")?;
        let mut names = Vec::new();
        for p in list.named_children(&mut list.walk()) {
            let name = self.text(p).trim();
            if !env.vars.contains_key(name) {
                return None;
            }
            names.push(name);
        }
        (!names.is_empty()).then_some(names)
    }

    /// `std::ifstream in(path)`, `std::string s(text)`
    fn construct(
        &mut self,
        ty: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
        line: u64,
        env: &mut Env,
    ) -> AbstractValue {
        let _ = env;
        let short = ty.rsplit("::").next().unwrap_or(ty);
        if let Some(hit) = match_c_sink(ty, short, args, raw_args) {
            // `DES_cblock key = {{1, 2}}` only declares data.
            if hit.scope != super::super::frameworks::SinkArgScope::Unconditional {
                self.record_poly_framework_hit(line, hit, None, args, true);
            }
        }
        if short.contains("fstream") {
            return AbstractValue::Unknown;
        }
        match args {
            [only] if only.is_any_tainted() => only.clone(),
            [AbstractValue::ConstStr(s)] => AbstractValue::ConstStr(s.clone()),
            _ if args.iter().any(AbstractValue::is_any_tainted) => AbstractValue::Tainted,
            _ => AbstractValue::Unknown,
        }
    }

    /// Pointers to arrays and parsers, and new parsers, after `name = value`.
    pub(super) fn note_c_binding(&mut self, name: &str, value: Option<Node<'a>>, env: &mut Env) {
        self.c.points_to.remove(name);
        env.vars.remove(&format!("{name}#xml"));
        env.vars.remove(&format!("{name}#refs"));
        let Some(value) = value else { return };
        let text = self.text(value);
        if text.contains("::fgXerces") {
            env.vars.insert(
                format!("{name}#feature"),
                AbstractValue::ConstStr(text.to_owned()),
            );
        }
        if creates_xml_parser(text, self.source) {
            env.vars
                .insert(format!("{name}#xml"), AbstractValue::ConstBool(false));
            return;
        }
        let target = match text.split_once("->getDomConfig") {
            Some((parser, _)) => Some(parser.trim()),
            None => self.c_target(value).filter(|t| t.1).map(|t| t.0),
        };
        let Some(target) = target else { return };
        let root = self.c_root(target).to_owned();
        let is_array = self.var_types.get(&root).is_some_and(|t| t.ends_with("[]"));
        if root != name && (is_array || env.vars.contains_key(&format!("{root}#xml"))) {
            self.c.points_to.insert(name.to_owned(), root);
        }
    }

    /// Configuration and use of a Xerces parser. It resolves external entities by default.
    fn c_parser_call(
        &mut self,
        func_txt: &str,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
        line: u64,
        env: &mut Env,
    ) {
        let (recv, method) = split_callee(func_txt);
        let object = recv
            .split("->")
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("")
            .trim();
        let root = self.c_root(object).to_owned();
        let key = format!("{root}#xml");
        if recv.is_empty() || !env.vars.contains_key(&key) && !method.starts_with("set") {
            // An unknown function may configure a parser it is given.
            if self.c.functions.is_none_or(|f| !f.contains_key(func_txt)) {
                for (target, _) in nodes.iter().filter_map(|n| self.c_target(*n)) {
                    let root = self.c_root(target);
                    let key = format!("{root}#xml");
                    if env.vars.contains_key(&key) {
                        env.vars.insert(key, AbstractValue::Unknown);
                    }
                }
            }
            return;
        }
        let on = |i: usize| matches!(args.get(i), Some(AbstractValue::ConstBool(true)));
        match method {
            "setDisableDefaultEntityResolution" => {
                env.vars.insert(key, AbstractValue::ConstBool(on(0)));
            }
            "setFeature" | "setParameter" => {
                let feature = nodes.first().map_or("", |n| self.text(*n));
                let held = env.get_var(&format!("{feature}#feature")).as_const_str();
                let feature = held.as_deref().unwrap_or(feature);
                if feature.contains("DisableDefaultEntityResolution") {
                    env.vars.insert(key, AbstractValue::ConstBool(on(1)));
                }
            }
            // Expanding every reference in place allows entity bombs again.
            "setCreateEntityReferenceNodes" => {
                env.vars
                    .insert(format!("{root}#refs"), AbstractValue::ConstBool(on(0)));
            }
            // A resolver of the program's own decides what is loaded.
            "setEntityResolver" | "setXMLEntityResolver" | "setResourceResolver" => {
                env.vars.insert(key, AbstractValue::Unknown);
            }
            "parse" | "parseURI" | "parseFirst" => {
                let fixed = matches!(args.first(), Some(AbstractValue::ConstStr(_)));
                let expands = match env.vars.get(&key) {
                    Some(AbstractValue::ConstBool(true)) => matches!(
                        env.vars.get(&format!("{root}#refs")),
                        Some(AbstractValue::ConstBool(false) | AbstractValue::Clean)
                    ),
                    Some(AbstractValue::Unknown) | None => false,
                    Some(_) => true,
                };
                if expands && !fixed {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-611",
                        rule_id: "otto.verifier.cpp.xerces-xxe",
                        message: "Xerces parser expands XML entities; call setDisableDefaultEntityResolution(true) before parsing.",
                    });
                }
            }
            _ => {}
        }
    }

    /// `strstr(x, "..")`, `strchr(x, '/') == NULL`, `strncmp(base, x, strlen(base)) != 0` on the
    /// branch where `cond` is `holds`. True when the condition was one of these.
    pub(super) fn apply_c_guard(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) -> bool {
        let (call, found) = match cond.kind() {
            "call_expression" => (cond, holds),
            "binary_expression" => {
                let (Some(l), Some(r)) = (
                    cond.child_by_field_name("left"),
                    cond.child_by_field_name("right"),
                ) else {
                    return false;
                };
                let equal = match cond.child_by_field_name("operator").map(|n| self.text(n)) {
                    Some("==") => holds,
                    Some("!=") => !holds,
                    _ => return false,
                };
                let (call, other) = if l.kind() == "call_expression" {
                    (l, r)
                } else {
                    (r, l)
                };
                let nothing = self.text(other);
                let zero = matches!(nothing, "NULL" | "nullptr" | "0");
                if call.kind() != "call_expression" || !(zero || nothing.ends_with("::npos")) {
                    return false;
                }
                (call, !equal)
            }
            _ => return false,
        };
        let func = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n));
        let args: Vec<Node<'a>> = call
            .child_by_field_name("arguments")
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        let raw: Vec<&str> = args.iter().map(|n| self.text(*n).trim()).collect();
        let name = free_name(func).unwrap_or("");
        let (method_recv, method) = split_callee(func);
        let searched = match (name, raw.as_slice()) {
            ("strstr" | "strchr" | "strrchr" | "index", [text, needle]) => Some((*text, *needle)),
            _ if method == "find" && !method_recv.is_empty() && raw.len() == 1 => {
                Some((method_recv, raw[0]))
            }
            _ => None,
        };
        if let Some((text, needle)) = searched {
            if !found {
                match needle {
                    "\"..\"" | "\"../\"" => env.mark_no_parent_steps(text),
                    "\"/\"" | "'/'" => env.mark_no_separators(text),
                    _ => {}
                }
            }
            return true;
        }
        match (name, raw.as_slice()) {
            ("strcmp", [a, b]) if !found => {
                for (text, literal) in [(a, b), (b, a)] {
                    if is_plain_ident(text) {
                        if let Some(s) = parse_poly_string(literal) {
                            env.vars
                                .insert((*text).to_owned(), AbstractValue::ConstStr(s));
                        }
                    }
                }
                true
            }
            ("strncmp" | "memcmp" | "strncasecmp", [a, b, n]) if !found => {
                for (base, path) in [(a, b), (b, a)] {
                    let folder = if base.starts_with('"') {
                        parse_poly_string(base)
                            .map_or(AbstractValue::Unknown, AbstractValue::ConstStr)
                    } else {
                        env.get_var(base)
                    };
                    let whole_base = n.contains(&format!("strlen({base})"))
                        || n.contains(&format!("sizeof({base})"))
                        || matches!(&folder, AbstractValue::ConstStr(s) if *n == s.len().to_string());
                    if whole_base
                        && matches!(folder, AbstractValue::ConstStr(_))
                        && is_nontrivial_base_prefix(&folder, base)
                        && (env.normalized_vars.contains(*path) || env.has_no_parent_step(path))
                    {
                        let value = env.get_var(path).with_sanitized(CWE_MASK_PATH);
                        env.vars.insert((*path).to_owned(), value);
                    }
                }
                true
            }
            // C++ `canonical.string().rfind(base, 0) == 0` / `canonical.rfind(base, 0) == 0`
            _ if method == "rfind" && !found && raw.len() == 2 && raw[1] == "0" => {
                let base = raw[0];
                let path = method_recv
                    .strip_suffix(".string()")
                    .or_else(|| method_recv.strip_suffix(".native()"))
                    .unwrap_or(method_recv)
                    .trim();
                let (base_var, folder) = if base.starts_with('"') {
                    (
                        "",
                        parse_poly_string(base)
                            .map_or(AbstractValue::Unknown, AbstractValue::ConstStr),
                    )
                } else {
                    let b = base
                        .strip_suffix(".string()")
                        .or_else(|| base.strip_suffix(".native()"))
                        .unwrap_or(base)
                        .trim();
                    (b, env.get_var(b))
                };
                let canonical_base = !base_var.is_empty()
                    && env.normalized_vars.contains(base_var)
                    && matches!(&folder, AbstractValue::ConstStr(s)
                        if s.len() > 1 && s.starts_with(['/', '\\']) && !s.starts_with("//") && !s.contains(".."));
                if (is_nontrivial_base_prefix(&folder, base) || canonical_base)
                    && (env.normalized_vars.contains(path) || env.has_no_parent_step(path))
                {
                    let value = env.get_var(path).with_sanitized(CWE_MASK_PATH);
                    env.vars.insert(path.to_owned(), value);
                }
                true
            }
            _ => false,
        }
    }

    /// True when `node` is `malloc(CONST)` or `calloc(CONST, CONST)` (fixed-size heap allocation).
    fn is_const_heap_alloc(&self, mut node: Node<'a>) -> bool {
        for _ in 0..4 {
            match node.kind() {
                "cast_expression" => {
                    if let Some(v) = node.child_by_field_name("value") {
                        node = v;
                    } else {
                        return false;
                    }
                }
                "parenthesized_expression" => {
                    if let Some(v) = node.named_child(0) {
                        node = v;
                    } else {
                        return false;
                    }
                }
                _ => break,
            }
        }
        if node.kind() != "call_expression" {
            return false;
        }
        let callee = node
            .child_by_field_name("function")
            .map_or("", |n| self.text(n));
        let Some(name) = free_name(callee) else {
            return false;
        };
        let Some(al) = node.child_by_field_name("arguments") else {
            return false;
        };
        let args: Vec<Node<'a>> = al.named_children(&mut al.walk()).collect();
        match name {
            "malloc" => args.first().is_some_and(|a| a.kind() == "number_literal"),
            "calloc" => {
                args.len() >= 2
                    && args[0].kind() == "number_literal"
                    && (args[1].kind() == "number_literal" || args[1].kind() == "sizeof_expression")
            }
            _ => false,
        }
    }

    fn expr_parses_tainted_int(&self, rhs_txt: &str, env: &Env) -> bool {
        let parsers = [
            "atoi(",
            "atol(",
            "atoll(",
            "strtol(",
            "strtoul(",
            "strtoll(",
            "strtoull(",
            "std::stoi(",
            "std::stol(",
            "std::stoul(",
            "stoi(",
            "stol(",
        ];
        if !parsers.iter().any(|p| rhs_txt.contains(p)) {
            return false;
        }
        if rhs_txt.contains("getenv(")
            || rhs_txt.contains("argv[")
            || rhs_txt.contains("get_param")
            || rhs_txt.contains("getParameter")
            || rhs_txt.contains("url_params")
        {
            return true;
        }
        env.vars
            .iter()
            .any(|(k, v)| v.is_any_tainted() && rhs_txt.contains(k.as_str()))
    }

    fn expr_mentions_tainted_int(&self, rhs_txt: &str) -> bool {
        self.c.tainted_ints.iter().any(|var| {
            rhs_txt.match_indices(var.as_str()).any(|(at, _)| {
                !rhs_txt[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
                    && !rhs_txt[at + var.len()..]
                        .starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        })
    }
}

/// String macros and constants an inlined body mentions.
fn file_constants(file: &FileContext, body: &str) -> Vec<(String, AbstractValue)> {
    file.constants
        .iter()
        .filter(|(name, _)| body.contains(name.as_str()))
        .map(|(name, value)| (name.clone(), AbstractValue::ConstStr(value.clone())))
        .collect()
}

/// Whether `body` contains `name = ..`.
fn reassigns(body: Node<'_>, name: &str, source: &str) -> bool {
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        if node.kind() == "assignment_expression"
            && node
                .child_by_field_name("left")
                .is_some_and(|l| l.utf8_text(source.as_bytes()) == Ok(name))
        {
            return true;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    false
}
