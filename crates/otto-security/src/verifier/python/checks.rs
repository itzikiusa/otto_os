//! Python checks that need more than one argument's taint: regular expressions, random and secret
//! values, archives, XML parsers, TLS versions, key sizes, error details in responses.

use std::collections::{HashMap, HashSet};

use tree_sitter::Node;

use super::super::eval::{
    AbstractValue, Env, SinkObservation, CWE_MASK_CRLF, CWE_MASK_PATH, CWE_MASK_REGEX,
    CWE_MASK_SQLI, CWE_MASK_SSRF, CWE_MASK_XSS, CWE_MASK_XXE, RAW_HEADER,
};
use super::super::regex_check::{self, Flags};
use super::{PyEvaluator, PyModuleInfo, KIND_LIST};

const KIND_REGEX: &str = "\0regex:";
const KIND_RANDOM: &str = "\0random";
const KIND_SECRET: &str = "\0secret";
const KIND_TAR: &str = "\0tar";
const KIND_TAR_ENTRY: &str = "\0tar-entry";
const KIND_ERROR: &str = "\0error";
const KIND_TRACE: &str = "\0trace";
const KIND_EXTERNAL_XML: &str = "\0external-xml";
const KIND_ONE_LINE: &str = "\0one-line";
const KIND_FLASK: &str = "\0flask";
const KIND_MADE_APP: &str = "\0made-app";
const KIND_HTTP: &str = "\0http";
const KIND_NONE: &str = "\0none";
const KIND_PATH: &str = "\0path";
/// Whether the address in the variable named after it passed a check.
pub(super) const KIND_URL_OK: &str = "\0url-ok:";
/// A dict or an outgoing request made by the code itself.
pub(super) const KIND_BUILT: &str = "\0built";
/// A check for a file, reported only when the function does nothing else with the path.
pub(super) const PATH_PROBE_RULE: &str = "otto.verifier.python.path-probe";

const REGEX_CALLS: &[&str] = &[
    "compile",
    "match",
    "search",
    "fullmatch",
    "prefixmatch",
    "sub",
    "subn",
    "split",
    "findall",
    "finditer",
];

/// Text of a Python string literal with its escapes resolved, except for bytes that aren't text.
fn string_text(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() == "concatenated_string" {
        let mut c = node.walk();
        return node
            .named_children(&mut c)
            .filter(|n| n.kind() != "comment")
            .map(|n| string_text(n, source))
            .collect();
    }
    if node.kind() != "string" {
        return None;
    }
    let raw = node.utf8_text(source.as_bytes()).ok()?;
    let quote = raw.find(['"', '\''])?;
    let prefix = raw[..quote].to_ascii_lowercase();
    if prefix.contains('f') || prefix.contains('t') {
        return None;
    }
    let body = &raw[quote..];
    let mark = if body.starts_with("\"\"\"") || body.starts_with("'''") {
        3
    } else {
        1
    };
    let body = body.get(mark..body.len().checked_sub(mark)?)?;
    if prefix.contains('r') {
        return Some(body.to_owned());
    }
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let next = chars.next()?;
        let mut code = |len: usize, radix: u32, first: Option<char>| -> Option<char> {
            let mut value = first.map_or(Some(0), |f| f.to_digit(radix))?;
            for _ in 0..len {
                match chars.peek().and_then(|c| c.to_digit(radix)) {
                    Some(d) => value = value * radix + d,
                    None if first.is_some() => break,
                    None => return None,
                }
                chars.next();
            }
            char::from_u32(value)
        };
        match next {
            '\n' => {}
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            'f' => out.push('\x0c'),
            'v' => out.push('\x0b'),
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            '\\' | '\'' | '"' => out.push(next),
            'x' => out.push(code(2, 16, None)?),
            'u' => out.push(code(4, 16, None)?),
            'U' => out.push(code(8, 16, None)?),
            '0'..='7' => out.push(code(2, 8, Some(next))?),
            _ => {
                out.push('\\');
                out.push(next);
            }
        }
    }
    Some(out)
}

/// A pattern built from literals, module constants and `+`, with the node to report.
fn pattern_text<'t>(
    node: Node<'t>,
    source: &str,
    names: &HashMap<&str, Node<'t>>,
    depth: u8,
) -> Option<(String, Node<'t>)> {
    if depth > 8 {
        return None;
    }
    match node.kind() {
        "string" | "concatenated_string" => Some((string_text(node, source)?, node)),
        "parenthesized_expression" => {
            let mut c = node.walk();
            let inner = node
                .named_children(&mut c)
                .find(|n| n.kind() != "comment")?;
            pattern_text(inner, source, names, depth + 1)
        }
        "identifier" => {
            let value = names.get(node.utf8_text(source.as_bytes()).ok()?)?;
            pattern_text(*value, source, names, depth + 1)
        }
        "binary_operator" => {
            let operator = node.child_by_field_name("operator")?;
            if operator.kind() != "+" {
                return None;
            }
            let (l, _) = pattern_text(node.child_by_field_name("left")?, source, names, depth + 1)?;
            let (r, _) =
                pattern_text(node.child_by_field_name("right")?, source, names, depth + 1)?;
            Some((l + &r, node))
        }
        _ => None,
    }
}

fn flags_in(text: &str) -> Flags {
    let has = |long: &str, short: &str| {
        text.contains(long)
            || text
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '.')
                .any(|w| w.strip_suffix(short).is_some_and(|w| w.ends_with('.')))
    };
    Flags {
        ignore_case: has("IGNORECASE", "I"),
        dot_all: has("DOTALL", "S"),
        multi_line: has("MULTILINE", "M"),
        verbose: has("VERBOSE", "X"),
    }
}

/// Fixed patterns of the file that can take exponential time or are weak HTML filters.
pub(super) fn check_patterns(
    root: Node<'_>,
    source: &str,
    info: &PyModuleInfo<'_>,
) -> Vec<SinkObservation> {
    let mut out = Vec::new();
    if !info
        .import_bindings
        .values()
        .any(|v| matches!(v.split('.').next(), Some("re" | "regex")))
    {
        return out;
    }
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("");
    // Names given one value at the top of the file.
    let mut names: HashMap<&str, Node<'_>> = HashMap::new();
    let mut twice: HashSet<&str> = HashSet::new();
    let mut calls = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node.kind() == "assignment" {
            if let (Some(l), Some(r)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) {
                let top = node
                    .parent()
                    .and_then(|p| p.parent())
                    .is_some_and(|p| p.id() == root.id());
                let name = source.get(l.byte_range()).unwrap_or("");
                if names.insert(name, r).is_some() || !top {
                    twice.insert(name);
                }
            }
        }
        if node.kind() == "call" {
            calls.push(node);
        }
        let mut c = node.walk();
        stack.extend(node.named_children(&mut c));
    }
    names.retain(|n, _| !twice.contains(n));
    let mut seen = HashSet::new();
    for call in calls {
        let (Some(func), Some(args)) = (
            call.child_by_field_name("function"),
            call.child_by_field_name("arguments"),
        ) else {
            continue;
        };
        let func = text(func);
        let full = match func.split_once('.') {
            Some((head, tail)) => match info.import_bindings.get(head) {
                Some(b) => format!("{b}.{tail}"),
                None => continue,
            },
            None => match info.import_bindings.get(func) {
                Some(b) => b.clone(),
                None => continue,
            },
        };
        let op = full
            .strip_prefix("re.")
            .or_else(|| full.strip_prefix("regex."));
        if !op.is_some_and(|op| REGEX_CALLS.contains(&op)) {
            continue;
        }
        let mut c = args.walk();
        let list: Vec<Node<'_>> = args
            .named_children(&mut c)
            .filter(|n| n.kind() != "comment")
            .collect();
        let pattern = list
            .iter()
            .find(|a| {
                a.child_by_field_name("name")
                    .is_some_and(|n| text(n) == "pattern")
            })
            .and_then(|a| a.child_by_field_name("value"))
            .or_else(|| list.first().copied());
        let Some(pattern) = pattern else { continue };
        let Some((value, at)) = pattern_text(pattern, source, &names, 0) else {
            continue;
        };
        let line = at.start_position().row as u64 + 1;
        let rest = source
            .get(pattern.end_byte()..args.end_byte())
            .unwrap_or("");
        let flags = flags_in(rest);
        if !seen.insert((line, value.clone())) {
            continue;
        }
        if regex_check::is_exponential(&value, flags) {
            out.push(SinkObservation {
                line,
                cwe: "CWE-1333",
                rule_id: "otto.verifier.python.redos",
                message: "This regular expression can take exponential time on a crafted text.",
            });
        }
        // `findall` picks something out of a text and leaves the text as it is.
        let picks = matches!(op, Some("findall" | "finditer"));
        if !picks && regex_check::misses_html_tags(&value, flags) && !is_only_named(call, source) {
            out.push(SinkObservation {
                line,
                cwe: "CWE-116",
                rule_id: "otto.verifier.python.html-tag-filter",
                message: "This HTML filter misses script tags or comments that browsers accept.",
            });
        }
    }
    out
}

/// `TAGS = re.compile(…)` in a file that never uses `TAGS`: what it is for can't be seen.
fn is_only_named(call: Node<'_>, source: &str) -> bool {
    let name = call
        .parent()
        .filter(|p| p.kind() == "assignment")
        .and_then(|p| p.child_by_field_name("left"))
        .filter(|n| n.kind() == "identifier")
        .and_then(|n| source.get(n.byte_range()));
    let Some(name) = name else { return false };
    let part = |c: char| c.is_alphanumeric() || c == '_';
    let uses = source.match_indices(name).filter(|(at, _)| {
        !source[..*at].ends_with(part) && !source[at + name.len()..].starts_with(part)
    });
    uses.count() < 2
}

/// Lower-case words of `snake_case`, `camelCase` and mixed names.
fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut lower_before = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
            lower_before = false;
            continue;
        }
        if out.is_empty() || (c.is_uppercase() && lower_before) {
            out.push(String::new());
        }
        lower_before = c.is_lowercase() || c.is_ascii_digit();
        if let Some(last) = out.last_mut() {
            last.extend(c.to_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn ends_with_words(words: &[String], end: &[&str]) -> bool {
    words.len() >= end.len()
        && words[words.len() - end.len()..]
            .iter()
            .zip(end)
            .all(|(a, b)| a == b)
}

/// Names of values that must not be shown or stored as they are: `password`, `user_ssn`.
fn is_secret_name(name: &str) -> bool {
    const ENDS: &[&[&str]] = &[
        &["password"],
        &["passwd"],
        &["passphrase"],
        &["pwd"],
        &["secret"],
        &["ssn"],
        &["ccn"],
        &["passport", "no"],
        &["passport", "number"],
        &["bank", "number"],
        &["cvv"],
        &["creditcard"],
        &["api", "key"],
        &["private", "key"],
        &["secret", "key"],
        &["access", "token"],
        &["auth", "token"],
        &["credit", "card"],
        &["debit", "card"],
        &["card", "number"],
        &["social", "security", "number"],
    ];
    // `PASSWORD = "password"` is the name of a field or a setting.
    if !name.chars().any(char::is_lowercase) {
        return false;
    }
    let words = words(name);
    ENDS.iter().any(|end| ends_with_words(&words, end))
        && !words.iter().any(|w| {
            matches!(
                w.as_str(),
                "is" | "has"
                    | "no"
                    | "hashed"
                    | "masked"
                    | "encrypted"
                    | "show"
                    | "use"
                    | "forgot"
                    | "reset"
                    | "hash"
                    | "invalid"
                    // Made to be sent back once by the same browser.
                    | "binding"
                    | "csrf"
            )
        })
}

/// Names of values an attacker must not be able to guess. `plain` also takes a bare `token`, which
/// in language processing is just a word.
fn is_guarded_name(name: &str, plain: bool) -> bool {
    const ENDS: &[&[&str]] = &[
        &["password"],
        &["passwd"],
        &["passphrase"],
        &["passcode"],
        &["secret"],
        &["otp"],
        &["csrf"],
        &["xsrf"],
        &["nonce"],
        &["salt"],
        &["sessionid"],
        &["session", "id"],
        &["session", "key"],
        &["api", "key"],
        &["secret", "key"],
        &["auth", "key"],
        &["encryption", "key"],
        &["remember", "me"],
        &["reset", "code"],
        &["verification", "code"],
        &["activation", "code"],
    ];
    const TOKENS: &[&str] = &[
        "access",
        "auth",
        "csrf",
        "xsrf",
        "session",
        "reset",
        "refresh",
        "api",
        "login",
        "user",
        "verification",
        "invite",
        "security",
        "remember",
        "confirmation",
        "activation",
    ];
    let words = words(name);
    // `rememberMe42`
    let trimmed: Vec<String> = words
        .iter()
        .map(|w| w.trim_end_matches(|c: char| c.is_ascii_digit()).to_owned())
        .filter(|w| !w.is_empty())
        .collect();
    ENDS.iter().any(|end| ends_with_words(&trimmed, end))
        || (trimmed.last().is_some_and(|w| w == "token")
            && (plain || trimmed.iter().any(|w| TOKENS.contains(&w.as_str()))))
}

/// The usual names of the function that builds a Flask app.
fn makes_an_app(full_name: &str) -> bool {
    matches!(
        full_name.rsplit('.').next(),
        Some("create_app" | "make_app" | "build_app")
    )
}

fn is_session_store(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    last.ends_with("session") || last.ends_with("sessions")
}

impl<'a> PyEvaluator<'a> {
    fn report(
        &mut self,
        line: u64,
        cwe: &'static str,
        rule_id: &'static str,
        message: &'static str,
    ) {
        self.analysis.detected_sinks.push(SinkObservation {
            line,
            cwe,
            rule_id,
            message,
        });
    }

    fn kind_is(&self, node: Node<'a>, env: &Env, kind: &str) -> bool {
        node.kind() == "identifier"
            && env
                .obj_concrete
                .get(self.text(node))
                .is_some_and(|k| k == kind)
    }

    /// Text that starts with a literal such as `wiki/`, `page.html?` or `?`.
    fn starts_with_page(&self, node: Node<'a>) -> bool {
        match node.kind() {
            "binary_operator" => node
                .child_by_field_name("left")
                .is_some_and(|l| self.starts_with_page(l)),
            "call" => node
                .child_by_field_name("function")
                .filter(|f| {
                    f.child_by_field_name("attribute")
                        .is_some_and(|a| self.text(a) == "format")
                })
                .and_then(|f| f.child_by_field_name("object"))
                .is_some_and(|o| self.starts_with_page(o)),
            "string" => {
                let text = self.text(node);
                let Some(at) = text.find(['"', '\'']) else {
                    return false;
                };
                let text = text[at..].trim_start_matches(['"', '\'']);
                text.find(['/', '?', '#']).is_some_and(|end| {
                    (end > 0 || !text.starts_with('/'))
                        && text[..end]
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                })
            }
            _ => false,
        }
    }

    fn is_none(&self, node: Node<'a>, env: &Env) -> bool {
        node.kind() == "none" || self.kind_is(node, env, KIND_NONE)
    }

    pub(super) fn is_pathlib_path(&self, node: Node<'a>, env: &Env) -> bool {
        self.kind_is(node, env, KIND_PATH)
            || matches!(
                self.full_name(node).as_deref(),
                Some("pathlib.Path" | "pathlib.PurePath")
            )
    }

    /// What the last item of `os.path.splitext(p)` or `os.path.split(p)` is free of.
    pub(super) fn last_path_part(&self, node: Node<'a>) -> Option<u32> {
        match self.full_name(node)?.as_str() {
            "os.path.splitext" => Some(CWE_MASK_PATH),
            "os.path.split" => Some(super::super::url_safety::ONE_SEGMENT),
            _ => None,
        }
    }

    /// `name, ext = os.path.splitext(p)`
    pub(super) fn name_last_path_part(&mut self, node: Node<'a>, env: &mut Env) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let Some(mask) = self.last_path_part(right) else {
            return;
        };
        let last = left
            .named_child(1)
            .filter(|n| left.named_child_count() == 2 && n.kind() == "identifier");
        if let (Some(last), Some(path)) = (last, self.argument(right, 0, &["p"])) {
            let value = self.eval_expr(path, env).with_sanitized(mask);
            env.vars.insert(self.text(last).to_owned(), value);
        }
    }

    /// True for `node` or any part of it, without going into nested functions.
    fn any_part(&self, node: Node<'a>, test: &dyn Fn(Node<'a>) -> bool) -> bool {
        let mut stack = vec![node];
        let mut left = 400;
        while let Some(n) = stack.pop() {
            left -= 1;
            if left == 0 {
                return false;
            }
            if test(n) {
                return true;
            }
            if n.kind() != "lambda" {
                let mut c = n.walk();
                stack.extend(n.named_children(&mut c));
            }
        }
        false
    }

    pub(super) fn full_name(&self, call: Node<'a>) -> Option<String> {
        let func = call
            .child_by_field_name("function")
            .filter(|_| call.kind() == "call")?;
        let text = self.text(func);
        let plain = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
        text.chars()
            .all(plain)
            .then(|| self.resolve_imported_prefix(text))
    }

    pub(super) fn argument(
        &self,
        call: Node<'a>,
        index: usize,
        names: &[&str],
    ) -> Option<Node<'a>> {
        let list = call.child_by_field_name("arguments")?;
        let mut c = list.walk();
        let args: Vec<Node<'a>> = list
            .named_children(&mut c)
            .filter(|n| n.kind() != "comment")
            .collect();
        args.iter()
            .find(|a| {
                a.child_by_field_name("name")
                    .is_some_and(|n| names.contains(&self.text(n)))
            })
            .and_then(|a| a.child_by_field_name("value"))
            .or_else(|| {
                args.get(index)
                    .copied()
                    .filter(|a| a.kind() != "keyword_argument")
            })
    }

    /// `random.random()` and the like, but not `random.SystemRandom()`.
    fn is_random(&self, node: Node<'a>, env: &Env) -> bool {
        self.any_part(node, &|n| {
            self.kind_is(n, env, KIND_RANDOM)
                || self.full_name(n).is_some_and(|f| {
                    f.strip_prefix("random.").is_some_and(|f| {
                        f != "seed" && f.starts_with(|c: char| c.is_ascii_lowercase())
                    })
                })
        })
    }

    /// What a new variable holds, for the checks in this file.
    pub(super) fn checked_kind(&mut self, node: Node<'a>, env: &mut Env) -> Option<String> {
        let name = self.full_name(node).unwrap_or_default();
        if node.kind() == "none" {
            return Some(KIND_NONE.to_owned());
        }
        if node.kind() == "dictionary"
            || name == "dict"
            || matches!(
                name.as_str(),
                "urllib.request.Request" | "urllib2.Request" | "requests.Request"
            )
        {
            return Some(KIND_BUILT.to_owned());
        }
        match name.as_str() {
            "re.compile" | "regex.compile" => {
                let pattern = self.argument(node, 0, &["pattern"])?;
                let text =
                    string_text(pattern, self.source).or_else(|| self.constant_text(pattern))?;
                return Some(format!("{KIND_REGEX}{text}"));
            }
            "getpass.getpass" => return Some(KIND_SECRET.to_owned()),
            "traceback.format_exc" | "traceback.format_exception" | "traceback.format_tb" => {
                return Some(KIND_TRACE.to_owned())
            }
            "flask.Flask" => return Some(KIND_FLASK.to_owned()),
            "requests.Session"
            | "requests.session"
            | "httpx.Client"
            | "httpx.AsyncClient"
            | "aiohttp.ClientSession"
            | "urllib3.PoolManager" => return Some(KIND_HTTP.to_owned()),
            "pathlib.Path" | "pathlib.PurePath" => return Some(KIND_PATH.to_owned()),
            "tarfile.open" | "tarfile.TarFile" | "tarfile.TarFile.open" => {
                let fixed = self
                    .argument(node, 0, &["name"])
                    .is_some_and(|a| self.eval_expr(a, env).is_always_safe());
                return (!fixed).then(|| KIND_TAR.to_owned());
            }
            _ if makes_an_app(&name) => return Some(KIND_MADE_APP.to_owned()),
            _ => {}
        }
        if let Some(url) = self.checked_url(node) {
            return Some(format!("{KIND_URL_OK}{}", self.text(url)));
        }
        let text = self.text(node);
        if node.kind() == "call"
            && (text.contains(".replace(\"\\n\"")
                || text.contains(".replace('\\n'")
                || text.ends_with(".splitlines()"))
        {
            return Some(KIND_ONE_LINE.to_owned());
        }
        if self.is_random(node, env) {
            return Some(KIND_RANDOM.to_owned());
        }
        self.is_collection(node, env).then(|| KIND_LIST.to_owned())
    }

    fn constant_text(&self, node: Node<'a>) -> Option<String> {
        let value = self.module.values.get(self.text(node))?;
        string_text(*value, self.source)
    }

    /// `with tarfile.open(p) as tar`, `except Exception as e`, `for entry in tar`.
    pub(super) fn note_bound_kind(&mut self, node: Node<'a>, env: &mut Env) {
        match node.kind() {
            "as_pattern" => {
                let (Some(value), Some(alias)) =
                    (node.named_child(0), node.child_by_field_name("alias"))
                else {
                    return;
                };
                if let Some(kind) = self.checked_kind(value, env) {
                    env.obj_concrete.insert(self.text(alias).to_owned(), kind);
                }
            }
            "except_clause" => {
                let head = self.text(node).split(':').next().unwrap_or("");
                // A narrow exception type often carries text meant for the user.
                let name = ["except Exception as ", "except BaseException as "]
                    .iter()
                    .find_map(|p| head.strip_prefix(p));
                if let Some(name) = name {
                    env.obj_concrete
                        .insert(name.trim().to_owned(), KIND_ERROR.to_owned());
                }
            }
            "for_statement" => {
                let (Some(left), Some(right), Some(body)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                    node.child_by_field_name("body"),
                ) else {
                    return;
                };
                let tar = self.text(right).trim_end_matches(".getmembers()");
                let from_tar = env.obj_concrete.get(tar).is_some_and(|k| k == KIND_TAR);
                let checked = [
                    "isabs",
                    "realpath",
                    "abspath",
                    "commonpath",
                    "commonprefix",
                    "resolve(",
                    "relative_to",
                    "normpath",
                ];
                if from_tar && !checked.iter().any(|c| self.text(body).contains(c)) {
                    env.obj_concrete
                        .insert(self.text(left).to_owned(), KIND_TAR_ENTRY.to_owned());
                }
            }
            _ => {}
        }
    }

    /// `token = random.random()`, `sessions[cookie] = value`.
    pub(super) fn check_random_target(&mut self, node: Node<'a>, env: &Env) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        // One entry of a list that was filled elsewhere: the list holds the secrets.
        let picks_one = self.full_name(right).as_deref() == Some("random.choice")
            && self
                .argument(right, 0, &["seq"])
                .is_some_and(|from| matches!(from.kind(), "identifier" | "attribute"));
        if picks_one || !self.is_random(right, env) {
            return;
        }
        let text = self.text(right);
        let bits = ["join(", "getrandbits", "randbytes"]
            .iter()
            .any(|f| text.contains(f));
        let guarded = match left.kind() {
            "identifier" => is_guarded_name(self.text(left), bits),
            "attribute" => left
                .child_by_field_name("attribute")
                .is_some_and(|a| is_guarded_name(self.text(a), bits)),
            "subscript" => {
                let store = left
                    .child_by_field_name("value")
                    .map_or("", |v| self.text(v));
                match left.child_by_field_name("subscript") {
                    Some(key) if key.kind() == "string" => {
                        is_guarded_name(self.text(key).trim_matches(['"', '\'']), bits)
                    }
                    // A training session filed under its day.
                    Some(key)
                        if key.kind() == "attribute"
                            && [".date", ".day", ".week", ".pk"]
                                .iter()
                                .any(|end| self.text(key).ends_with(end)) =>
                    {
                        false
                    }
                    // A session looked up by what the client sends.
                    Some(_) => is_session_store(store),
                    None => false,
                }
            }
            _ => false,
        };
        if guarded {
            self.report(
                self.line_of(node),
                "CWE-338",
                "otto.verifier.python.predictable-secret",
                "A secret comes from the random module, whose values can be predicted. Use the secrets module.",
            );
        }
    }

    /// Does this expression give out a password or the like?
    fn shows_secret(&self, node: Node<'a>, env: &Env, depth: u8) -> bool {
        if depth > 12 {
            return false;
        }
        let part = |n: Option<Node<'a>>| n.is_some_and(|n| self.shows_secret(n, env, depth + 1));
        let any_child = || {
            let mut c = node.walk();
            let all: Vec<Node<'a>> = node.named_children(&mut c).collect();
            all.into_iter()
                .any(|n| self.shows_secret(n, env, depth + 1))
        };
        match node.kind() {
            "identifier" => is_secret_name(self.text(node)) || self.kind_is(node, env, KIND_SECRET),
            "attribute" => node
                .child_by_field_name("attribute")
                .is_some_and(|a| is_secret_name(self.text(a))),
            "subscript" => node.child_by_field_name("subscript").is_some_and(|k| {
                k.kind() == "string" && is_secret_name(self.text(k).trim_matches(['"', '\'']))
            }),
            "call" => {
                let Some(func) = node.child_by_field_name("function") else {
                    return false;
                };
                let name = self.text(func);
                if name == "getpass.getpass" {
                    return true;
                }
                let last = name.rsplit('.').next().unwrap_or(name);
                match last {
                    "str" | "repr" => part(node.child_by_field_name("arguments")),
                    "encode" | "strip" | "decode" => part(func.child_by_field_name("object")),
                    "format" => {
                        func.child_by_field_name("object")
                            .is_some_and(|o| o.kind() == "string")
                            && part(node.child_by_field_name("arguments"))
                    }
                    _ => ["get_", "read_", "fetch_", "load_", "generate_"]
                        .iter()
                        .any(|p| last.strip_prefix(p).is_some_and(is_secret_name)),
                }
            }
            "keyword_argument" => part(node.child_by_field_name("value")),
            "interpolation" => part(
                node.child_by_field_name("expression")
                    .or_else(|| node.named_child(0)),
            ),
            "argument_list"
            | "binary_operator"
            | "string"
            | "concatenated_string"
            | "tuple"
            | "list"
            | "expression_list"
            | "parenthesized_expression" => any_child(),
            _ => false,
        }
    }

    fn check_secret_output(
        &mut self,
        node: Node<'a>,
        line: u64,
        obj: &str,
        method: &str,
        env: &Env,
    ) {
        let Some(args) = node.child_by_field_name("arguments") else {
            return;
        };
        let lower = obj.to_ascii_lowercase();
        let log = (obj.is_empty() && method == "print")
            || (matches!(obj, "sys.stdout" | "sys.stderr") && method == "write")
            || (matches!(
                method,
                "debug" | "info" | "warning" | "warn" | "error" | "critical" | "exception" | "log"
            ) && (lower.contains("log") || self.is_logger(obj)));
        // `print(generate_secret_key())` is how a tool hands a new key to the person who runs it.
        let hands_over = method == "print"
            && obj.is_empty()
            && args.named_child_count() == 1
            && args
                .named_child(0)
                .and_then(|a| self.full_name(a))
                .and_then(|f| f.rsplit('.').next().map(|f| f.starts_with("generate_")))
                .unwrap_or(false);
        // `print(password, file=f)` writes to that file.
        if log && !hands_over && self.shows_secret(args, env, 0) {
            self.report(
                line,
                "CWE-532",
                "otto.verifier.python.secret-in-log",
                "A password or other secret is written to the log or the console.",
            );
            return;
        }
        let file = match method {
            "write_text" | "write_bytes" => !obj.is_empty(),
            "write" | "writelines" => {
                obj.contains("open(")
                    || self
                        .source
                        .lines()
                        .filter(|l| l.contains("open("))
                        .any(|l| {
                            l.contains(&format!(" as {obj}:"))
                                || l.trim_start().starts_with(&format!("{obj} = "))
                        })
            }
            _ => false,
        };
        let cookie = method == "set_cookie"
            && self
                .argument(node, 1, &["value"])
                .is_some_and(|v| self.shows_secret(v, env, 0));
        if (file && self.shows_secret(args, env, 0)) || cookie {
            self.report(
                line,
                "CWE-312",
                "otto.verifier.python.secret-stored-in-clear",
                "A password or other secret is stored without encryption.",
            );
        }
    }

    fn is_logger(&self, obj: &str) -> bool {
        let made = format!("{obj} = logging.getLogger(");
        !obj.is_empty() && self.source.contains(&made)
    }

    /// Error details in a response: `return traceback.format_exc()`, `return str(e)`.
    pub(super) fn check_error_in_response(&mut self, expr: Node<'a>, line: u64, env: &Env) {
        if !self.is_route_handler && !self.answers_as_view(expr) {
            return;
        }
        let current = self.current_error(expr);
        let shown = self.any_part(expr, &|n| {
            if self.kind_is(n, env, KIND_TRACE)
                || matches!(
                    self.full_name(n).as_deref(),
                    Some("traceback.format_exc" | "traceback.format_exception")
                )
            {
                return true;
            }
            let caught = n.kind() == "identifier" && current == Some(self.text(n));
            if !caught && !self.kind_is(n, env, KIND_ERROR) {
                return false;
            }
            // `e.code` or `status_of(e)` don't show the message.
            let Some(parent) = n.parent() else {
                return true;
            };
            match parent.kind() {
                "attribute" => matches!(
                    parent
                        .child_by_field_name("attribute")
                        .map(|a| self.text(a)),
                    Some("args" | "message" | "__traceback__")
                ),
                "argument_list" => parent
                    .parent()
                    .and_then(|c| c.child_by_field_name("function"))
                    .is_some_and(|f| {
                        matches!(
                            self.text(f),
                            "str" | "repr" | "jsonify" | "make_response" | "HttpResponse"
                        )
                    }),
                _ => true,
            }
        });
        if shown {
            self.report(
                line,
                "CWE-209",
                "otto.verifier.python.error-details-in-response",
                "The response shows the details of an internal error to the client.",
            );
        }
    }

    /// `return HttpResponse(…)` in a Django view or error page. No route stands above those.
    fn answers_as_view(&self, expr: Node<'a>) -> bool {
        let name = self.full_name(expr).unwrap_or_default();
        let name = name.rsplit('.').next().unwrap_or("");
        let answers = matches!(name, "JsonResponse" | "render")
            || (name.starts_with("HttpResponse") && !name.contains("Redirect"));
        if !answers || !self.imports.iter().any(|i| i.contains("django")) {
            return false;
        }
        let Some(func) = self.function_around(expr) else {
            return false;
        };
        func.child_by_field_name("parameters").is_some_and(|p| {
            self.text(p)
                .trim_matches(['(', ')'])
                .split([',', ':', '='])
                .any(|name| name.trim() == "request")
        })
    }

    fn function_around(&self, node: Node<'a>) -> Option<Node<'a>> {
        let mut at = node;
        while at.kind() != "function_definition" {
            at = at.parent()?;
        }
        Some(at)
    }

    /// The name of the error in `kind, error = sys.exc_info()[:2]` of the function around `node`.
    fn current_error(&self, node: Node<'a>) -> Option<&'a str> {
        let func = self.function_around(node)?;
        self.text(func).lines().find_map(|line| {
            let (names, given) = line.split_once('=')?;
            let given = given.trim().strip_prefix("sys.exc_info()")?;
            let name = match given {
                "[1]" => names,
                "" | "[:2]" => names.split(',').nth(1)?,
                _ => return None,
            };
            Some(name.trim())
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_more_calls(
        &mut self,
        node: Node<'a>,
        line: u64,
        func: &str,
        obj: &str,
        method: &str,
        recv: &AbstractValue,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        env: &mut Env,
    ) {
        let full = self.resolve_imported_prefix(func);
        // `redirect("wiki/" + name)` stays on this host.
        let sinks = &self.analysis.detected_sinks;
        let redirects = sinks.iter().any(|s| s.line == line && s.cwe == "CWE-601");
        let target = self
            .argument(node, 0, &["to", "url", "location"])
            .filter(|_| redirects);
        let own_page = |v: &AbstractValue| {
            let mark = super::super::url_safety::FIXED_ORIGIN;
            matches!(v, AbstractValue::Sanitized(m) if m & mark != 0)
        };
        let given = pos.first().or_else(|| {
            ["to", "url", "location", "redirect_to"]
                .iter()
                .find_map(|k| kw.get(*k))
        });
        if target.is_some_and(|a| self.starts_with_page(a) || self.is_moved_page(a, env))
            || (redirects && given.is_some_and(own_page))
        {
            self.analysis
                .detected_sinks
                .retain(|s| s.line != line || s.cwe != "CWE-601");
        }
        self.check_regex_call(node, line, &full, obj, method, pos, kw, env);
        self.check_secret_output(node, line, obj, method, env);
        self.check_archive(node, line, obj, method, env);
        self.check_xml(node, line, &full, obj, method, pos, env);
        self.check_settings(node, line, &full, obj, method, pos, kw, env);
        self.check_headers(node, line, func, obj, method, pos, env);

        // Asking whether a file exists tells an attacker about files elsewhere.
        let probe = match full.as_str() {
            _ if !self.is_route_handler && !self.http_handler => None,
            "os.path.exists" | "os.path.isfile" | "os.path.isdir" | "os.path.getsize"
            | "os.stat" | "os.listdir" => pos.first(),
            _ if !obj.is_empty()
                && matches!(
                    method,
                    "exists" | "is_file" | "is_dir" | "iterdir" | "unlink"
                )
                // `documents.filter(…).exists()` asks the database.
                && ![".filter(", ".exclude(", ".objects", ".all(", ".query"]
                    .iter()
                    .any(|w| obj.contains(w))
                && self
                    .import_bindings
                    .values()
                    .any(|v| v.starts_with("pathlib")) =>
            {
                Some(recv)
            }
            _ => None,
        };
        if probe.is_some_and(|p| p.is_tainted_for(CWE_MASK_PATH)) {
            self.report(
                line,
                "CWE-22",
                PATH_PROBE_RULE,
                "The client chooses which path is looked up on disk.",
            );
        }
        if self.http_handler
            && func == "self.wfile.write"
            && pos.first().is_some_and(|v| v.is_tainted_for(CWE_MASK_XSS))
            // HTML built right here; what an unknown function returns may be escaped.
            && node.child_by_field_name("arguments").is_some_and(|a| {
                self.any_part(a, &|n| n.kind() == "string" && self.text(n).contains('<'))
            })
            && self.answers_html(node)
        {
            self.report(
                line,
                "CWE-79",
                "otto.verifier.python.reflected-xss",
                "Untrusted input is written into an HTML page without escaping.",
            );
        }
        if env.obj_concrete.get(obj).is_some_and(|k| k == KIND_HTTP) {
            let index = match method {
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => Some(0),
                "request" | "stream" => Some(1),
                _ => None,
            };
            let url = index.and_then(|i| kw.get("url").or_else(|| pos.get(i)));
            let sinks = &self.analysis.detected_sinks;
            if url.is_some_and(|u| u.is_tainted_for(CWE_MASK_SSRF))
                && !sinks.iter().any(|s| s.line == line && s.cwe == "CWE-918")
            {
                self.report(
                    line,
                    "CWE-918",
                    "otto.verifier.python.ssrf",
                    "The client chooses which server this request goes to.",
                );
            }
        }
        let sql_text = method == "text"
            && self.module.values.get(obj).is_some_and(|v| {
                self.full_name(*v).as_deref() == Some("flask_sqlalchemy.SQLAlchemy")
            });
        if sql_text
            && kw
                .get("text")
                .or_else(|| pos.first())
                .is_some_and(|t| t.is_tainted_for(CWE_MASK_SQLI))
        {
            self.report(
                line,
                "CWE-89",
                "otto.verifier.python.sql-injection",
                "Untrusted input becomes part of an SQL text. Use bound parameters.",
            );
        }
        let table = obj.ends_with(".objects") || obj.contains(".objects.");
        if table && self.takes_client_keys(node, env) {
            let writes = matches!(
                method,
                "create" | "update" | "get_or_create" | "update_or_create"
            );
            if writes {
                self.report(
                    line,
                    "CWE-915",
                    "otto.verifier.python.mass-assignment",
                    "The client chooses which columns of the row are set. Name the allowed ones.",
                );
            } else if matches!(method, "filter" | "exclude" | "get") {
                self.report(
                    line,
                    "CWE-943",
                    "otto.verifier.python.orm-injection",
                    "The client chooses which columns are searched, so it can find out hidden values such as password hashes.",
                );
            }
        }
        // A cookie the server later trusts.
        if matches!(method, "set_cookie" | "set_signed_cookie") {
            let name = self
                .argument(node, 0, &["key"])
                .map_or("", |n| self.text(n).trim_matches(['"', '\'']));
            let value = self.argument(node, 1, &["value"]);
            if is_guarded_name(name, true) && value.is_some_and(|v| self.is_random(v, env)) {
                self.report(
                    line,
                    "CWE-338",
                    "otto.verifier.python.predictable-secret",
                    "A secret comes from the random module, whose values can be predicted. Use the secrets module.",
                );
            }
        }
    }

    /// `f(**request.GET.dict())` and `f(**{field: 1})` with a `field` the client sent.
    fn takes_client_keys(&mut self, call: Node<'a>, env: &mut Env) -> bool {
        let Some(list) = call.child_by_field_name("arguments") else {
            return false;
        };
        let mut c = list.walk();
        let args: Vec<Node<'a>> = list
            .named_children(&mut c)
            .filter(|n| n.kind() == "dictionary_splat")
            .filter_map(|n| n.named_child(0))
            .collect();
        for given in args {
            if given.kind() != "dictionary" {
                if self.eval_expr(given, env).is_unprotected() {
                    return true;
                }
                continue;
            }
            let mut c = given.walk();
            let keys: Vec<Node<'a>> = given
                .named_children(&mut c)
                .filter_map(|pair| pair.child_by_field_name("key"))
                .collect();
            if keys
                .into_iter()
                .any(|key| self.eval_expr(key, env).is_unprotected())
            {
                return true;
            }
        }
        false
    }

    /// Does the method around `node` answer with HTML? Without a content type the browser guesses.
    fn answers_html(&self, node: Node<'a>) -> bool {
        let mut at = node;
        while let Some(parent) = at.parent() {
            at = parent;
            if at.kind() == "function_definition" {
                break;
            }
        }
        let near = self.text(at).to_ascii_lowercase();
        let text = if near.contains("content-type") {
            near
        } else {
            self.source.to_ascii_lowercase()
        };
        text.contains("text/html") || !text.contains("content-type")
    }

    #[allow(clippy::too_many_arguments)]
    fn check_regex_call(
        &mut self,
        node: Node<'a>,
        line: u64,
        full: &str,
        obj: &str,
        method: &str,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        env: &Env,
    ) {
        if !REGEX_CALLS.contains(&method) {
            return;
        }
        let module = full == format!("re.{method}") || full == format!("regex.{method}");
        let mut pattern = None;
        if module {
            let value = kw.get("pattern").or_else(|| pos.first());
            if value.is_some_and(|v| v.is_tainted_for(CWE_MASK_REGEX)) {
                self.report(
                    line,
                    "CWE-1333",
                    "otto.verifier.python.regex-injection",
                    "The client chooses the regular expression, so it can make the server hang. Use re.escape.",
                );
                return;
            }
            pattern = self
                .argument(node, 0, &["pattern"])
                .and_then(|p| string_text(p, self.source).or_else(|| self.constant_text(p)));
        } else if let Some(kind) = env.obj_concrete.get(obj) {
            pattern = kind.strip_prefix(KIND_REGEX).map(str::to_owned);
        } else if let Some(value) = self.module.values.get(obj) {
            if matches!(self.full_name(*value).as_deref(), Some("re.compile")) {
                pattern = self
                    .argument(*value, 0, &["pattern"])
                    .and_then(|p| string_text(p, self.source).or_else(|| self.constant_text(p)));
            }
        }
        let Some(pattern) = pattern else { return };
        let index = usize::from(module) + usize::from(matches!(method, "sub" | "subn"));
        let text = kw.get("string").or_else(|| pos.get(index));
        if method == "compile" || !text.is_some_and(super::carries_input) {
            return;
        }
        let anchored = matches!(method, "match" | "fullmatch" | "prefixmatch");
        if regex_check::is_quadratic(&pattern, Flags::default(), anchored) {
            self.report(
                line,
                "CWE-1333",
                "otto.verifier.python.slow-regex",
                "A long text from the client makes this regular expression very slow.",
            );
        }
    }

    fn check_archive(&mut self, node: Node<'a>, line: u64, obj: &str, method: &str, env: &mut Env) {
        if !matches!(method, "extractall" | "extract") {
            return;
        }
        let direct = obj.contains("tarfile.open(")
            && !obj.contains("tarfile.open('")
            && !obj.contains("tarfile.open(\"");
        if !direct && env.obj_concrete.get(obj).is_none_or(|k| k != KIND_TAR) {
            return;
        }
        let filter = self.argument(node, usize::MAX, &["filter"]);
        let trusted = filter.is_none_or(|f| {
            let value = self.eval_expr(f, env).as_const_str();
            matches!(value.as_deref(), Some("fully_trusted")) || self.is_none(f, env)
        });
        if !trusted {
            return;
        }
        let every = if method == "extract" {
            self.argument(node, 0, &["member"])
                .is_some_and(|m| self.kind_is(m, env, KIND_TAR_ENTRY))
        } else {
            self.argument(node, 1, &["members"])
                .is_none_or(|m| self.is_none(m, env) || self.text(m) == obj)
        };
        if every {
            self.report(
                line,
                "CWE-22",
                "otto.verifier.python.archive-traversal",
                "Files of an archive are unpacked without a check, so they can land outside the folder. Use filter='data'.",
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_xml(
        &mut self,
        node: Node<'a>,
        line: u64,
        full: &str,
        obj: &str,
        method: &str,
        pos: &[AbstractValue],
        env: &mut Env,
    ) {
        if method == "setFeature" && !obj.is_empty() {
            let on = matches!(
                pos.get(1),
                Some(AbstractValue::ConstBool(true) | AbstractValue::ConstInt(1))
            );
            let external = self.argument(node, 0, &[]).is_some_and(|f| {
                let f = self.text(f);
                f.ends_with("feature_external_ges")
                    || f.ends_with("feature_external_pes")
                    || f.contains("external-general-entities")
            });
            if external {
                if on {
                    env.obj_concrete
                        .insert(obj.to_owned(), KIND_EXTERNAL_XML.to_owned());
                } else {
                    env.obj_concrete.remove(obj);
                }
            }
            return;
        }
        let with_parser = matches!(
            full,
            "xml.dom.minidom.parseString"
                | "xml.dom.minidom.parse"
                | "xml.dom.pulldom.parseString"
                | "xml.dom.pulldom.parse"
        ) && self
            .argument(node, 1, &["parser"])
            .is_some_and(|p| self.kind_is(p, env, KIND_EXTERNAL_XML));
        let by_parser = method == "parse"
            && env
                .obj_concrete
                .get(obj)
                .is_some_and(|k| k == KIND_EXTERNAL_XML);
        if (with_parser || by_parser) && pos.first().is_some_and(|x| x.is_tainted_for(CWE_MASK_XXE))
        {
            self.report(
                line,
                "CWE-611",
                "otto.verifier.python.xxe",
                "Untrusted XML reaches a parser that loads external entities.",
            );
        }
    }

    /// `AutoAddPolicy` of `paramiko.AutoAddPolicy()`, also through another name for it.
    fn last_part(&self, node: Option<Node<'a>>) -> String {
        node.map_or(String::new(), |n| {
            let full = self.resolve_imported_prefix(self.text(n).trim_end_matches("()"));
            full.rsplit('.').next().unwrap_or("").to_owned()
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn check_settings(
        &mut self,
        node: Node<'a>,
        line: u64,
        full: &str,
        obj: &str,
        method: &str,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        env: &Env,
    ) {
        let version = match full {
            "ssl.SSLContext" => self.last_part(self.argument(node, 0, &["protocol"])),
            "ssl.wrap_socket" => self.last_part(self.argument(node, usize::MAX, &["ssl_version"])),
            "OpenSSL.SSL.Context" => self.last_part(self.argument(node, 0, &["method"])),
            _ => String::new(),
        };
        if matches!(
            version.as_str(),
            "PROTOCOL_SSLv2"
                | "PROTOCOL_SSLv3"
                | "PROTOCOL_TLSv1"
                | "PROTOCOL_TLSv1_1"
                | "SSLv2_METHOD"
                | "SSLv3_METHOD"
                | "TLSv1_METHOD"
                | "TLSv1_1_METHOD"
        ) {
            self.report(
                line,
                "CWE-327",
                "otto.verifier.python.old-tls-version",
                "This connection uses an SSL or TLS version with known weaknesses.",
            );
        }

        let bits = match full {
            "cryptography.hazmat.primitives.asymmetric.rsa.generate_private_key" => {
                kw.get("key_size").or_else(|| pos.get(1))
            }
            "cryptography.hazmat.primitives.asymmetric.dsa.generate_private_key" => {
                kw.get("key_size").or_else(|| pos.first())
            }
            "Crypto.PublicKey.RSA.generate"
            | "Crypto.PublicKey.DSA.generate"
            | "Cryptodome.PublicKey.RSA.generate"
            | "Cryptodome.PublicKey.DSA.generate" => kw.get("bits").or_else(|| pos.first()),
            _ => None,
        };
        if matches!(bits, Some(AbstractValue::ConstInt(n)) if *n < 2048) {
            self.report(
                line,
                "CWE-326",
                "otto.verifier.python.short-key",
                "This key is too short. Use at least 2048 bits.",
            );
        }

        // The name of a Windows pipe is no file.
        let pipe = self
            .argument(node, 1, &["prefix"])
            .is_some_and(|p| self.text(p).contains("pipe\\"));
        if matches!(full, "tempfile.mktemp" | "os.tempnam" | "os.tmpnam") && !pipe {
            self.report(
                line,
                "CWE-377",
                "otto.verifier.python.guessable-temp-file",
                "Another user can create this temporary file first. Use tempfile.mkstemp.",
            );
        }

        if method == "set_missing_host_key_policy"
            && matches!(
                self.last_part(self.argument(node, 0, &["policy"])).as_str(),
                "AutoAddPolicy" | "WarningPolicy"
            )
        {
            self.report(
                line,
                "CWE-295",
                "otto.verifier.python.unchecked-host-key",
                "This SSH client accepts unknown host keys.",
            );
        }

        if full.starts_with("requests.")
            && matches!(kw.get("verify"), Some(AbstractValue::ConstInt(0)))
        {
            self.report(
                line,
                "CWE-295",
                "otto.verifier.python.insecure-tls",
                "TLS certificate verification disabled via verify=0.",
            );
        }

        let middleware = matches!(method, "add_middleware" | "Middleware")
            && self.last_part(self.argument(node, 0, &[])) == "CORSMiddleware";
        let given = |name: &str| self.argument(node, usize::MAX, &[name]);
        let star = |o: Node<'a>| {
            self.any_part(o, &|n| {
                n.kind() == "string" && self.text(n).trim_matches(['"', '\'']) == "*"
            })
        };
        let on = |name: &str| matches!(kw.get(name), Some(AbstractValue::ConstBool(true)));
        // Without a list, `flask_cors` answers whichever website asks.
        let flask_cors = full == "flask_cors.CORS"
            && on("supports_credentials")
            && given("origins")
                .or_else(|| given("resources"))
                .is_none_or(star);
        let any_origin =
            middleware && on("allow_credentials") && given("allow_origins").is_some_and(star);
        if any_origin || flask_cors {
            self.report(
                line,
                "CWE-942",
                "otto.verifier.python.cors-any-origin",
                "Any website can read answers to requests that carry the user's cookies.",
            );
        }

        let flask = method == "run"
            && (env.obj_concrete.get(obj).is_some_and(|k| k == KIND_FLASK)
                || self
                    .module
                    .values
                    .get(obj)
                    .is_some_and(|v| self.full_name(*v).as_deref() == Some("flask.Flask")));
        let local = kw.get("host").and_then(AbstractValue::as_const_str);
        let local = matches!(local.as_deref(), Some("127.0.0.1" | "localhost" | "::1"));
        let made = method == "run"
            && !local
            && (env
                .obj_concrete
                .get(obj)
                .is_some_and(|k| k == KIND_MADE_APP)
                || self
                    .module
                    .values
                    .get(obj)
                    .is_some_and(|v| self.full_name(*v).is_some_and(|f| makes_an_app(&f))));
        if flask || made {
            let on = |v: &AbstractValue| {
                matches!(v, AbstractValue::ConstBool(true))
                    || matches!(v, AbstractValue::ConstInt(n) if *n != 0)
            };
            if kw.get("debug").or_else(|| pos.get(2)).is_some_and(on) {
                self.report(
                    line,
                    "CWE-215",
                    "otto.verifier.python.flask-debug",
                    "Flask's debug mode lets a visitor run code through the error page.",
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_headers(
        &mut self,
        node: Node<'a>,
        line: u64,
        func: &str,
        obj: &str,
        method: &str,
        pos: &[AbstractValue],
        env: &Env,
    ) {
        let multi_line = |i: usize, this: &Self| {
            pos.get(i)
                .is_some_and(|v| v.is_tainted_for(CWE_MASK_CRLF) && v.is_tainted_for(RAW_HEADER))
                && this
                    .argument(node, i, &[])
                    .is_some_and(|a| !this.kind_is(a, env, KIND_ONE_LINE))
        };
        // The server splits the raw headers at line breaks, so only decoded text can hold one.
        let http_server = (!self.http_handler
            || self.source.contains("unquote")
            || self.source.contains("parse_qs"))
            && self
                .import_bindings
                .values()
                .any(|v| v.starts_with("http.server"));
        let hit = if method == "send_header" && http_server {
            multi_line(0, self) || multi_line(1, self)
        } else if func == "start_response" {
            multi_line(1, self)
        } else {
            // Werkzeug rejects line breaks in the value but not in the name.
            matches!(method, "add" | "set" | "setdefault")
                && obj.rsplit('.').next() == Some("headers")
                && self
                    .import_bindings
                    .values()
                    .any(|v| v.starts_with("werkzeug") || v.starts_with("flask"))
                && multi_line(0, self)
        };
        if hit {
            self.report(
                line,
                "CWE-113",
                "otto.verifier.python.header-injection",
                "The client can put line breaks into a response header and so add its own headers.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::hits;
    use super::*;

    #[test]
    fn slow_patterns_and_weak_html_filters_are_found_where_they_are_written() {
        let src = "import re\nfrom regex import compile as rc\nWORDS = r'^(\\w+\\s?)*$'\nNOT_USED = r'(a+)+$'\nGOOD = re.compile(r'^\\w+$')\ndef f(x):\n    return re.match(WORDS, x)\nA = re.compile('(a|b' + '|a)*c')\nB = rc('''(x+)+y''')\nC = re.compile(r'<script.*?>.*?</script>', re.I | re.S)\nD = re.compile(r'(?:.|\\n)*b', re.DOTALL)\nE = re.compile(r'(?:.|\\n)*b')\nF = C.sub('', '')\n";
        assert_eq!(hits(src, "CWE-1333"), [3, 8, 9, 11]);
        assert_eq!(hits(src, "CWE-116"), [10]);
        // Nobody in this file uses it.
        assert!(hits(&src.replace("C.sub", "A.sub"), "CWE-116").is_empty());
    }

    #[test]
    fn the_client_must_not_choose_or_overload_a_pattern() {
        let src = "import re\nfrom flask import request\ndef a():\n    p = request.args['p']\n    re.search(p, 'x')\n    re.search(re.escape(p), 'x')\n    re.sub(r'\\s+$', '', p)\n    re.sub(r'^\\s+', '', p)\n    r = re.compile(r'\\s+$')\n    r.sub('', p)\n    r.sub('', 'fixed')\n";
        assert_eq!(hits(src, "CWE-1333"), [5, 7, 10]);
    }

    #[test]
    fn secrets_need_a_strong_source() {
        let src = "import random, secrets, string\ndef a(sessions, cookie, vocab, r):\n    token = ''.join(random.choice(string.ascii_letters) for _ in range(9))\n    value = str(random.random())[2:]\n    sessions[cookie] = value\n    r.set_cookie('session_id', value)\ndef b(sessions, cookie, vocab, r):\n    token = secrets.token_hex(16)\n    value = str(random.SystemRandom().random())\n    sessions[cookie] = value\n    color = random.choice(vocab)\n    next_token = random.choice(vocab)\n    sessions['color'] = color\n    r.set_cookie('bucket', color)\n";
        assert_eq!(hits(src, "CWE-338"), [3, 5, 6]);
    }

    #[test]
    fn secrets_are_not_printed_or_stored() {
        let src = "import logging\nimport getpass\ndef a(user, password, path):\n    logging.info('login %s %s', user, password)\n    print(f'pw {password}')\n    x = getpass.getpass()\n    print(x)\n    with open(path, 'w') as f:\n        f.write(password)\ndef b(user, password, path, sock):\n    logging.info('login %s', user)\n    print('Enter your password')\n    print(len(password), mask(password))\n    password_hash = hash_it(password)\n    print(password_hash)\n    sock.write(password)\n    with open(path, 'w') as f:\n        f.write(user)\n";
        assert_eq!(hits(src, "CWE-532"), [4, 5, 7]);
        assert_eq!(hits(src, "CWE-312"), [9]);
    }

    #[test]
    fn archives_are_unpacked_inside_their_folder() {
        let src = "import tarfile\nimport os\ndef a(name):\n    tar = tarfile.open(name)\n    tar.extractall()\n    for e in tar:\n        tar.extract(e, '/tmp')\n    with tarfile.open(name) as t:\n        t.extractall('/tmp', filter='fully_trusted')\ndef b(name):\n    tar = tarfile.open(name)\n    tar.extractall(filter='data')\n    tar.extractall(members=safe(tar))\n    for e in tar:\n        if os.path.isabs(e.name) or '..' in e.name:\n            raise ValueError()\n        tar.extract(e, '/tmp')\n    own = tarfile.open('own.tar')\n    own.extractall()\n";
        assert_eq!(hits(src, "CWE-22"), [5, 7, 9]);
    }

    #[test]
    fn xml_parsers_with_external_entities_need_trusted_xml() {
        let src = "import xml.dom.minidom\nimport xml.sax\nimport xml.sax.handler\nfrom flask import request\ndef a():\n    p = xml.sax.make_parser()\n    p.setFeature(xml.sax.handler.feature_external_ges, True)\n    xml.dom.minidom.parseString(request.data, p)\n    xml.dom.minidom.parseString('<a/>', p)\ndef b():\n    p = xml.sax.make_parser()\n    xml.dom.minidom.parseString(request.data, p)\n    p.setFeature(xml.sax.handler.feature_external_ges, False)\n    xml.dom.minidom.parseString(request.data, p)\n";
        assert_eq!(hits(src, "CWE-611"), [8]);
    }

    #[test]
    fn weak_settings_are_found_through_names() {
        let src = "import ssl\nimport requests\nfrom OpenSSL import SSL\nfrom flask import Flask\nfrom tempfile import mktemp\nfrom cryptography.hazmat.primitives.asymmetric import rsa\nfrom paramiko.client import AutoAddPolicy, RejectPolicy, SSHClient\napp = Flask(__name__)\ngen = rsa.generate_private_key\nBITS = 1024\ndef f():\n    pass\nMETHOD = SSL.SSLv3_METHOD\nSSL.Context(METHOD)\nssl.SSLContext(ssl.PROTOCOL_TLSv1)\nssl.SSLContext(ssl.PROTOCOL_TLSv1_2)\ngen(65537, BITS)\ngen(65537, 2048)\nmktemp()\nc = SSHClient()\nc.set_missing_host_key_policy(AutoAddPolicy)\nc.set_missing_host_key_policy(RejectPolicy)\nrequests.get('https://a.example', verify=0)\nrequests.get('https://a.example', verify=1)\napp.run(debug=True)\napp.run(debug=False)\n";
        assert_eq!(hits(src, "CWE-327"), [14, 15]);
        assert_eq!(hits(src, "CWE-326"), [17]);
        assert_eq!(hits(src, "CWE-377"), [19]);
        assert_eq!(hits(src, "CWE-295"), [21, 23]);
        assert_eq!(hits(src, "CWE-215"), [25]);
    }

    #[test]
    fn internal_errors_stay_out_of_responses() {
        let src = "import traceback\nfrom flask import Flask, jsonify\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    try:\n        run()\n    except Exception as e:\n        return jsonify({'error': str(e)})\n@app.route('/b')\ndef b():\n    try:\n        run()\n    except:\n        text = traceback.format_exc()\n        return text\n@app.route('/c')\ndef c():\n    try:\n        run()\n    except ValueError as e:\n        return str(e)\n    except Exception as e:\n        log(e)\n        return 'failed', e.code\n";
        assert_eq!(hits(src, "CWE-209"), [9, 16]);
    }

    #[test]
    fn error_pages_of_django_do_not_show_the_error() {
        let src = "import sys\nfrom django.http import HttpResponseServerError, JsonResponse\ndef handler_500(request):\n    kind, error = sys.exc_info()[:2]\n    return HttpResponseServerError(template.render({'error': error}))\ndef other_500(request):\n    kind, error = sys.exc_info()[:2]\n    log(error)\n    return HttpResponseServerError(template.render({'id': 5}))\nclass A:\n    def get(self, request, pk):\n        try:\n            run()\n        except Exception as e:\n            return JsonResponse({'error': str(e)})\n    def helper(self, text):\n        try:\n            run()\n        except Exception as e:\n            return JsonResponse({'error': str(e)})\n    def post(self, request):\n        try:\n            run()\n        except ValueError as e:\n            return JsonResponse({'error': str(e)})\n";
        assert_eq!(hits(src, "CWE-209"), [5, 15]);
    }

    #[test]
    fn a_new_key_is_handed_to_the_person_who_asked_for_it() {
        let src = "from keys import generate_secret_key, get_secret_key\nprint(generate_secret_key())\nprint(get_secret_key())\n";
        assert_eq!(hits(src, "CWE-532"), [3]);
        let src = "def a(r, binding_secret, password):\n    r.set_cookie('b', binding_secret)\n    r.set_cookie('p', password)\n";
        assert_eq!(hits(src, "CWE-312"), [3]);
    }

    #[test]
    fn picking_tags_out_of_a_text_is_no_filter() {
        let src = "import re\ndef a(t):\n    re.findall(r'<script.*?>.*?</script>', t, re.I | re.S)\n    re.sub(r'<script.*?>.*?</script>', '', t, flags=re.I | re.S)\n";
        assert_eq!(hits(src, "CWE-116"), [4]);
    }

    #[test]
    fn asking_the_database_is_no_path_lookup() {
        let src = "import pathlib\nfrom flask import request\n@app.route('/a')\ndef a():\n    return str(rows.filter(id=request.args['i']).exists())\n@app.route('/b')\ndef b():\n    p = pathlib.Path('/srv') / request.args['p']\n    return str(p.exists())\n";
        assert_eq!(hits(src, "CWE-22"), [9]);
    }

    #[test]
    fn a_day_in_a_calendar_is_no_session_id() {
        let src = "import random\ndef a(sessions, day, cookie):\n    plan = random.choice([1, 2])\n    sessions[day.date] = plan\n    sessions[cookie] = plan\n";
        assert_eq!(hits(src, "CWE-338"), [5]);
    }

    #[test]
    fn header_names_and_raw_headers_take_no_line_breaks() {
        let src = "from flask import request\nfrom werkzeug.datastructures import Headers\nfrom http.server import BaseHTTPRequestHandler\ndef a(self):\n    v = request.args['v']\n    headers = Headers()\n    headers.add(v, 'x')\n    headers.add('X-A', v)\n    self.send_header('X-A', v)\n    clean = v.replace('\\r', '').replace('\\n', '')\n    self.send_header('X-A', clean)\n";
        assert_eq!(hits(src, "CWE-113"), [7, 9]);
    }

    #[test]
    fn a_path_lookup_is_reported_when_nothing_else_uses_the_path() {
        let src = "import os\nimport pathlib\nfrom flask import request\n@app.route('/a')\ndef a():\n    if os.path.exists('/srv/' + request.args['p']):\n        return 1\n@app.route('/b')\ndef b():\n    p = pathlib.Path('/srv') / request.args['p']\n    return p.exists()\n@app.route('/c')\ndef c():\n    p = '/srv/' + request.args['p']\n    if os.path.exists(p):\n        return open(p)\n@app.route('/d')\ndef d():\n    return os.path.exists('/srv/x')\ndef not_a_page(request):\n    return os.path.exists(request.data)\n";
        assert_eq!(hits(src, "CWE-22"), [6, 11, 16]);
    }

    #[test]
    fn the_standard_http_server_brings_input() {
        let src = "import os\nfrom urllib.parse import urlparse, parse_qs\nfrom http.server import BaseHTTPRequestHandler\nclass H(BaseHTTPRequestHandler):\n    def do_GET(self):\n        v = parse_qs(urlparse(self.path).query).get('v', [''])[0]\n        os.system(v)\n        self.send_header('X-A', v)\n        origin = self.headers.get('Origin')\n        self.send_header('X-B', origin)\n        os.system(self.headers['X-C'])\n        os.system(self.rfile.read(9))\n        os.system(self.server_version)\nclass Other:\n    def do_GET(self):\n        os.system(self.path)\nclass Files(BaseHTTPRequestHandler):\n    def do_GET(self):\n        open(self.translate_path(self.path))\n        open(self.path)\n";
        assert_eq!(hits(src, "CWE-78"), [7, 11, 12]);
        assert_eq!(hits(src, "CWE-113"), [8]);
        assert_eq!(hits(src, "CWE-22"), [20]);
        // Without decoding, a header line stays one line.
        let src = "from http.server import BaseHTTPRequestHandler\nclass H(BaseHTTPRequestHandler):\n    def do_GET(self):\n        self.send_header('X-A', pick(self.headers.get('Accept')))\n";
        assert!(hits(src, "CWE-113").is_empty());
    }

    #[test]
    fn pages_of_the_standard_http_server_can_carry_scripts() {
        let page = |kind: &str| {
            format!("import html\nfrom http.server import BaseHTTPRequestHandler\nclass H(BaseHTTPRequestHandler):\n    def do_GET(self):\n        self.send_header('Content-Type', '{kind}')\n        self.wfile.write(('<p>' + self.path).encode())\n        self.wfile.write(('<p>' + html.escape(self.path)).encode())\n        self.wfile.write(self.page(self.path))\n")
        };
        assert_eq!(hits(&page("text/html"), "CWE-79"), [6]);
        assert!(hits(&page("text/plain"), "CWE-79").is_empty());
    }

    #[test]
    fn a_request_the_code_builds_itself_is_not_input() {
        let src = "from urllib.request import Request, urlopen\nfrom flask import request as r\ndef a(repo, body):\n    request = Request(repo, data=body)\n    return urlopen(request)\ndef b():\n    request = {'image': '/srv/a'}\n    open(request['image'])\n    open(request.get('image'))\ndef c(request):\n    open(request.args['p'])\ndef d():\n    request = Request(r.args['u'])\n    urlopen(request)\n    open(r.args['p'])\n";
        assert_eq!(hits(src, "CWE-918"), [14]);
        assert_eq!(hits(src, "CWE-22"), [11, 15]);
        let src =
            "from urllib import request\ndef a(url):\n    request.urlopen(request.Request(url))\n";
        assert!(hits(src, "CWE-918").is_empty());
    }

    #[test]
    fn a_file_extension_cannot_leave_the_folder() {
        let src = "import os\nfrom pathlib import Path\nfrom flask import request\ndef a(payload):\n    f = request.args['f']\n    open('/srv/a' + Path(f).suffix)\n    open('/srv/a' + ''.join(Path(f).suffixes))\n    p = Path(f)\n    open('/srv/a' + p.suffix)\n    open('/srv/a' + os.path.splitext(f)[1])\n    open('/srv/a' + os.path.splitext(f)[0])\n    open('/srv/a' + str(p.parent))\n    open('/srv/a' + request.json.suffix)\n";
        assert_eq!(hits(src, "CWE-22"), [11, 12, 13]);
    }

    #[test]
    fn cors_middleware_with_any_origin_and_cookies() {
        let src = "from starlette.middleware import Middleware\nfrom starlette.middleware.cors import CORSMiddleware\nm = [Middleware(CORSMiddleware, allow_origins=['*'], allow_credentials=True)]\nn = [Middleware(CORSMiddleware, allow_origins=['*'])]\no = [Middleware(CORSMiddleware, allow_origins=['https://a.example'], allow_credentials=True)]\napp.add_middleware(CORSMiddleware, allow_origins=['*'], allow_credentials=True)\n";
        assert_eq!(hits(src, "CWE-942"), [3, 6]);
    }

    #[test]
    fn names_that_hold_none_mean_no_filter() {
        let src = "import tarfile\ndef a(name):\n    how = None\n    tar = tarfile.open(name)\n    tar.extractall(filter=how)\n    how = 'fully_trusted'\n    for e in tar:\n        tar.extract(e, filter=how)\n    how = 'data'\n    tar.extractall(filter=how)\n    for e in tar:\n        tar.extract(e, filter=how)\n";
        assert_eq!(hits(src, "CWE-22"), [5, 8]);
    }

    #[test]
    fn random_text_that_is_no_secret() {
        let src = "import random, tempfile\ndef a():\n    token = random.randrange(99)\n    boundary = '==%d==' % token\n    pipe = tempfile.mktemp(prefix=r'\\\\.\\pipe\\pyc-', dir='')\n    reset_token = random.randrange(99)\n    name = tempfile.mktemp()\n";
        assert_eq!(hits(src, "CWE-338"), [6]);
        assert_eq!(hits(src, "CWE-377"), [7]);
    }

    #[test]
    fn picking_from_a_list_makes_no_new_secret() {
        let src = "import random, string\ndef a(found):\n    api_key = random.choice(found)\n    reset_token = ''.join(random.choice(string.ascii_letters) for _ in range(9))\n";
        assert_eq!(hits(src, "CWE-338"), [4]);
    }

    #[test]
    fn http_sessions_are_followed_through_names() {
        let src = "import requests, httpx, aiohttp\nfrom flask import request, session\ndef a(other):\n    u = request.args['u']\n    session = requests.Session()\n    session.get(u)\n    s = httpx.Client()\n    s.request('GET', u)\n    s.post('https://a.example/x', data=u)\n    s.get('https://a.example/' + u)\n    s.get(url=f'https://{u}/a')\n    other.get(u)\n    session = {}\n    session.get(u)\nasync def b():\n    u = request.args['u']\n    async with aiohttp.ClientSession() as c:\n        async with c.get(u) as r:\n            pass\n";
        assert_eq!(hits(src, "CWE-918"), [6, 8, 11, 18]);
    }

    #[test]
    fn cookies_for_every_website() {
        let src = "from flask import Flask\nfrom flask_cors import CORS\napp = Flask(__name__)\nCORS(app, supports_credentials=True)\nCORS(app)\nCORS(app, supports_credentials=True, origins=['https://a.example'])\nCORS(app, supports_credentials=True, resources={'/a': {'origins': '*'}})\nCORS(app, supports_credentials=True, origins=ALLOWED)\n";
        assert_eq!(hits(src, "CWE-942"), [4, 7]);
        let django = "CORS_ALLOW_ALL_ORIGINS = True\nCORS_ALLOW_CREDENTIALS = True\n";
        assert_eq!(hits(django, "CWE-942"), [1]);
        for safe in [
            "CORS_ALLOW_ALL_ORIGINS = DEBUG\nCORS_ALLOW_CREDENTIALS = True\n",
            "CORS_ALLOW_ALL_ORIGINS = True\nCORS_ALLOW_CREDENTIALS = False\n",
            "CORS_ALLOW_ALL_ORIGINS = True\nCORS_ALLOW_CREDENTIALS = True\nif PROD:\n    CORS_ALLOW_ALL_ORIGINS = False\n",
        ] {
            assert!(hits(safe, "CWE-942").is_empty(), "{safe}");
        }
    }

    #[test]
    fn the_client_does_not_choose_the_columns() {
        let src = "from django.db import models\ndef a(request):\n    User.objects.create(**request.POST.dict())\n    User.objects.filter(**request.GET.dict())\n    k = request.GET['k']\n    User.objects.filter(**{k: 1})\n    User.objects.filter(**{'name': k})\n    User.objects.filter(name=k)\n    if k in ('name', 'city'):\n        User.objects.filter(**{k: 1})\n";
        assert_eq!(hits(src, "CWE-915"), [3]);
        assert_eq!(hits(src, "CWE-943"), [4, 6]);
    }

    #[test]
    fn sql_text_of_flask_sqlalchemy() {
        let src = "from flask import request, Flask\nfrom flask_sqlalchemy import SQLAlchemy\ndb = SQLAlchemy()\ndef a(page):\n    u = request.args['u']\n    db.text('select ' + u)\n    db.text('select 1')\n    page.text(u)\n";
        assert_eq!(hits(src, "CWE-89"), [6]);
    }

    #[test]
    fn name_words() {
        assert!(
            is_secret_name("dbPassword") && is_secret_name("user_ssn") && is_secret_name("api_key")
        );
        assert!(
            !is_secret_name("password_length")
                && !is_secret_name("PASSWORD")
                && !is_secret_name("has_password")
        );
        assert!(is_guarded_name("rememberMe42", false) && is_guarded_name("resetToken", false));
        assert!(!is_guarded_name("token", false) && is_guarded_name("token", true));
    }
}
