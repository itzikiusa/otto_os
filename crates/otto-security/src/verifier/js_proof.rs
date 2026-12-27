//! A second look at an alert that depends on data flow in JavaScript or TypeScript.
//!
//! The evaluator keeps a value tainted when it cannot tell. This check asks the opposite: is there
//! direct proof that request input reaches the call, with nothing on the way that could have
//! checked or replaced it? It follows assignments, texts, and functions of the same file. When the
//! value was used in a condition, went through a function that was not read, or was looked up by
//! key, nobody knows, and [`ParsedFile::gap`] says why.

use super::eval::AbstractValue;
use super::frameworks::{js_ts, svelte, FrameworkSinkHit, SinkArgScope};
use super::polyglot::{is_function_node, parse_poly, PolyLang};
use super::url_safety::literal_fixes_origin;
use std::cell::Cell;
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

const NO_INPUT: &str =
    "Otto did not see a request value reach this call, so nothing shows that a visitor can choose it.";
const CALLER: &str =
    "The value comes from code that calls this function. Otto did not see a caller that passes request input.";
const CHECKED: &str =
    "The value, or something made from it, is used in a condition before this call. It may already be checked there.";
const UNREAD: &str =
    "The value went through a function that Otto could not judge. It may be checked or replaced there.";
const LOOKUP: &str =
    "The request only picks an entry by its key. The value itself comes from the program.";
const REPLACED: &str = "The value may be replaced with another one before this call.";
const PREFIX: &str =
    "Something else stands in front of the request value, so it may not be able to choose the site.";
const OWN_ADDRESS: &str =
    "The target is the address of this request itself, not one that a visitor picks.";
const UPLOAD: &str = "The server chose this file name itself when it stored the upload.";
const ESCAPED: &str =
    "A parsed address has its special characters escaped, so it cannot add markup.";
const TOO_LONG: &str = "Otto could not follow the value all the way to this call.";

/// Nested expressions and calls followed for one value, and all steps for one alert.
const MAX_DEPTH: u8 = 60;
const MAX_STEPS: u32 = 1500;
/// A longer line is packed code, where names say nothing and a walk takes long.
const MAX_LINE: usize = 20_000;

/// Calls that hand their arguments on.
const PASSING_CALLS: &[&str] = &[
    "$derived",
    "$state",
    "Array.from",
    "Buffer.from",
    "JSON.parse",
    "Object.assign",
    "Object.entries",
    "Object.fromEntries",
    "Object.keys",
    "Object.values",
    "Promise.resolve",
    "React.useState",
    "String",
    "atob",
    "classNames",
    "clsx",
    "decodeURI",
    "decodeURIComponent",
    "join",
    "normalize",
    "parse",
    "path.dirname",
    "path.join",
    "path.normalize",
    "path.posix.join",
    "path.relative",
    "path.resolve",
    "qs.parse",
    "querystring.parse",
    "querystring.unescape",
    "resolve",
    "unescape",
    "url.format",
    "url.parse",
    "url.resolve",
    "useState",
    "util.format",
];
/// Methods that hand on what they are called on.
const PASSING_METHODS: &[&str] = &[
    "at",
    "concat",
    "get",
    "getAll",
    "join",
    "normalize",
    "pop",
    "replace",
    "replaceAll",
    "reverse",
    "shift",
    "slice",
    "split",
    "substr",
    "substring",
    "toLowerCase",
    "toString",
    "toUpperCase",
    "trim",
    "trimEnd",
    "trimStart",
    "valueOf",
];
/// Calls that only store, send or print a value, or ask whether something is there.
const HARMLESS_CALLS: &[&str] = &[
    "$",
    "Boolean",
    "access",
    "add",
    "append",
    "cookie",
    "debug",
    "emit",
    "end",
    "error",
    "exists",
    "existsSync",
    "header",
    "info",
    "isArray",
    "jQuery",
    "json",
    "log",
    "push",
    "redirect",
    "send",
    "set",
    "setAttribute",
    "setHeader",
    "setItem",
    "stat",
    "statSync",
    "status",
    "trace",
    "unshift",
    "warn",
    "write",
    "writeHead",
];
/// The end of a request member that holds the address of the request itself.
const ADDRESS_PARTS: &[&str] = &[
    "URL",
    "asPath",
    "baseURI",
    "documentURI",
    "fullPath",
    "href",
    "location",
    "origin",
    "originalUrl",
    "path",
    "pathname",
    "url",
];
/// Parts of a parsed address. A test of one part is a test of the address.
const URL_PARTS: &[&str] = &[
    "host", "hostname", "href", "origin", "pathname", "port", "protocol",
];
/// Object keys that name where a redirect or a request goes.
const TARGET_KEYS: &[&str] = &[
    "baseurl",
    "destination",
    "external",
    "headers",
    "host",
    "hostname",
    "href",
    "location",
    "pathname",
    "redirect",
    "redirectto",
    "to",
    "uri",
    "url",
];
const MARKUP_KEYS: &[&str] = &[
    "__html",
    "dangerouslysetinnerhtml",
    "html",
    "innerhtml",
    "srcdoc",
];
/// Attributes that hold an address or markup.
const LINK_ATTRIBUTES: &[&str] = &[
    "action",
    "dangerouslySetInnerHTML",
    "data",
    "formAction",
    "href",
    "html",
    "source",
    "src",
    "srcDoc",
    "to",
    "uri",
    "xlinkHref",
];
/// Handing over one of these as a whole says nothing about one value in it.
const WHOLE_OBJECTS: &[&str] = &[
    "c", "context", "ctx", "document", "event", "location", "req", "request", "res", "route",
    "router", "this", "window",
];
/// Objects that run what they get as a query.
const DATABASES: &[&str] = &[
    "conn",
    "connection",
    "database",
    "db",
    "knex",
    "pool",
    "prisma",
    "sequelize",
    "trx",
    "tx",
];
/// Parts of a page that show what is written to them.
const SHOWN_PARTS: &[&str] = &[
    "className",
    "href",
    "innerHTML",
    "innerText",
    "outerHTML",
    "src",
    "style",
    "textContent",
    "title",
    "value",
];
/// Words in the name of a test that holds for the values to keep out.
const REFUSING_WORDS: &[&str] = &[
    "absolute",
    "bad",
    "black",
    "block",
    "denied",
    "deny",
    "disallow",
    "evil",
    "extern",
    "forbid",
    "invalid",
    "loopback",
    "malicious",
    "private",
    "remote",
    "reserved",
    "unsafe",
];
/// Words in the name of a test that holds for the values to let in.
const ACCEPTING_WORDS: &[&str] = &[
    "allow",
    "inside",
    "permit",
    "safe",
    "same",
    "trust",
    "valid",
    "whitelist",
];
/// Statements after which the rest of a function does not run.
const LEAVING: &[&str] = &[
    "break_statement",
    "continue_statement",
    "return_statement",
    "throw_statement",
    "yield_expression",
];
/// Types of a request that a framework hands to a handler.
const REQUEST_TYPES: &[&str] = &[
    "Context",
    "ExpressRequest",
    "FastifyRequest",
    "IncomingMessage",
    "NextApiRequest",
    "NextRequest",
    "Req",
    "Request",
    "RequestEvent",
    "any",
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Redirect,
    Ssrf,
    Path,
    Sql,
    Xss,
    Prototype,
}

impl Kind {
    /// `None` for a rule that does not follow a value to a call.
    fn of_rule(rule: &str) -> Option<Self> {
        let is = |word: &str| rule.contains(word);
        Some(match rule {
            "redirect-check-misses-backslash" | "router-open-redirect" => return None,
            "active-url" => Self::Redirect,
            "express-res-sendfile" => Self::Path,
            _ if is("redirect") => Self::Redirect,
            _ if is("path-traversal") => Self::Path,
            _ if is("ssrf") => Self::Ssrf,
            _ if is("xss") => Self::Xss,
            _ if is("sql-injection") && !is("nosql") => Self::Sql,
            _ if is("prototype-pollution") => Self::Prototype,
            _ => return None,
        })
    }

    fn cwes(self) -> &'static [&'static str] {
        match self {
            Self::Redirect => &["CWE-601"],
            Self::Ssrf => &["CWE-918"],
            Self::Path => &["CWE-22", "CWE-73"],
            Self::Sql => &["CWE-89"],
            Self::Xss => &["CWE-79"],
            Self::Prototype => &["CWE-1321"],
        }
    }

    /// Only the site part of the value matters.
    fn picks_site(self) -> bool {
        matches!(self, Self::Redirect | Self::Ssrf)
    }
}

/// What is known about a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    /// No input was found in it.
    Nothing,
    /// Input may be in it, with the reason why that is not certain.
    Unclear(&'static str),
    /// The address of the request itself.
    Address,
    /// Input as the client sent it.
    Input,
}

impl Seen {
    fn carries(self) -> bool {
        matches!(self, Self::Address | Self::Input)
    }

    fn rank(self) -> u8 {
        match self {
            Self::Nothing => 0,
            Self::Unclear(_) => 1,
            Self::Address => 2,
            Self::Input => 3,
        }
    }

    /// The one of two possible values that says more.
    fn or(self, other: Self) -> Self {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }

    /// The part `key` of this value.
    fn part(self, key: &str) -> Self {
        match self {
            _ if matches!(key, "length" | "size") => Self::Nothing,
            // Its query values are decoded again.
            Self::Unclear(ESCAPED) if key == "searchParams" => Self::Input,
            Self::Address if key != "[0]" && !ADDRESS_PARTS.contains(&key) => Self::Input,
            seen => seen,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origin {
    Value,
    Element,
    Parameter,
    Unknown,
}

/// Where a name gets its value.
struct Binding<'a> {
    /// The block or function that the name belongs to.
    scope: Node<'a>,
    origin: Origin,
    node: Node<'a>,
    /// `.query.next` when the name is taken out of a pattern.
    path: String,
}

/// A test that decides what runs next.
struct Condition<'a> {
    test: Node<'a>,
    owner: Node<'a>,
    function: Node<'a>,
}

#[derive(Default)]
struct Facts<'a> {
    bindings: HashMap<&'a str, Vec<Binding<'a>>>,
    writes: HashMap<&'a str, Vec<Node<'a>>>,
    functions: HashMap<&'a str, Vec<Node<'a>>>,
    /// Imported names, with the module they come from.
    modules: HashMap<&'a str, &'a str>,
    calls: HashMap<&'a str, Vec<Node<'a>>>,
    conditions: Vec<Condition<'a>>,
    /// Names set to a value, with the function around them.
    values: Vec<(&'a str, Node<'a>, Node<'a>)>,
    /// Calls whose result nobody uses.
    dropped: Vec<(Node<'a>, Node<'a>)>,
    /// What starts on the line of the alert.
    on_line: Vec<Node<'a>>,
}

/// The place from which a value is looked at.
#[derive(Clone, Copy)]
struct At<'f, 'a> {
    frame: Option<&'f Frame<'f, 'a>>,
    /// Tests up to here can have stopped the value.
    until: usize,
    /// Assignments up to here can have set it.
    before: usize,
    /// Tests before this one saw another value.
    since: usize,
    depth: u8,
}

/// A call that was followed into a function of the file.
struct Frame<'f, 'a> {
    function: Node<'a>,
    call: Node<'a>,
    caller: At<'f, 'a>,
}

/// One JavaScript, TypeScript, Vue or Svelte file.
pub(crate) struct ParsedFile {
    pub(crate) path: String,
    source: String,
    tree: Tree,
    /// Lines outside of the scripts of a Vue or Svelte file, by index.
    markup: Vec<Option<String>>,
    svelte: bool,
    packed: bool,
}

impl ParsedFile {
    pub(crate) fn new(path: &str, lines: &[String]) -> Option<Self> {
        let ending = path.rsplit('.').next()?;
        let mixed = matches!(ending, "vue" | "svelte");
        let lang = match ending {
            "js" | "jsx" | "mjs" | "cjs" => PolyLang::JavaScript,
            "ts" | "mts" | "cts" | "vue" | "svelte" => PolyLang::TypeScript,
            "tsx" => PolyLang::Tsx,
            _ => return None,
        };
        let mut markup = Vec::new();
        let source = if mixed {
            let mut script = false;
            let mut kept = String::new();
            for line in lines {
                let text = line.trim_start();
                let inside = script && !text.starts_with("</script");
                if text.starts_with("<script") {
                    script = !text.contains("</script");
                } else if !inside {
                    script = false;
                }
                kept += if inside { line.as_str() } else { "" };
                kept.push('\n');
                markup.push((!inside).then(|| line.clone()));
            }
            kept
        } else {
            lines.join("\n")
        };
        Some(Self {
            path: path.to_owned(),
            tree: parse_poly(lang, &source)?,
            source,
            markup,
            svelte: ending == "svelte",
            packed: lines.iter().any(|line| line.len() > MAX_LINE),
        })
    }

    /// Whether `rule` depends on data flow.
    pub(crate) fn covers(rule: &str) -> bool {
        Kind::of_rule(rule).is_some()
    }

    /// Why nothing proves that input reaches the call on `line`. `None` when it does, or when
    /// `rule` does not depend on data flow.
    pub(crate) fn gap(&self, rule: &str, line: u64) -> Option<&'static str> {
        let kind = Kind::of_rule(rule)?;
        if self.packed {
            return Some(TOO_LONG);
        }
        let row = (line as usize).checked_sub(1)?;
        let look = Look {
            source: &self.source,
            root: self.tree.root_node(),
            kind,
            link: rule == "active-url",
            svelte: self.svelte,
            facts: collect(self.tree.root_node(), &self.source, row),
            steps: Cell::new(MAX_STEPS),
        };
        let seen = match self.markup.get(row) {
            Some(Some(text)) => look.markup(text),
            _ => look.sinks(),
        };
        match seen {
            Seen::Input => None,
            Seen::Address if !kind.picks_site() => None,
            Seen::Address => Some(OWN_ADDRESS),
            Seen::Unclear(why) => Some(why),
            Seen::Nothing => Some(NO_INPUT),
        }
    }
}

/// The children that are code.
fn parts(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|child| child.kind() != "comment")
        .collect()
}

fn text_of<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

/// The text without spaces, `?.` and `!.`, and with one kind of quotes.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().filter(|c| !c.is_whitespace()).peekable();
    while let Some(c) = chars.next() {
        match c {
            '?' if chars.peek() == Some(&'.') => {
                chars.next();
                if !matches!(chars.peek(), Some('[' | '(')) {
                    out.push('.');
                }
            }
            '!' if chars.peek() == Some(&'.') => {}
            '\'' => out.push('"'),
            c => out.push(c),
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

/// `req.url`, but not `req.body.url`, which the client fills in as it likes.
fn is_own_address(member: &str) -> bool {
    let mut names = member.rsplit('.');
    let sent = [
        "body", "cookies", "data", "form", "headers", "input", "params", "query",
    ];
    names
        .next()
        .is_some_and(|last| ADDRESS_PARTS.contains(&last))
        && !names.any(|name| sent.contains(&name))
}

/// `query` of `.query.next`.
fn first_part(path: &str) -> &str {
    let path = path.trim_start_matches('.');
    path.split(['.', '[']).next().unwrap_or("")
}

/// `req` of `req.query.next`.
fn first_word(path: &str) -> &str {
    path.split(|c| !is_word(c)).next().unwrap_or("")
}

fn contains(outer: Node<'_>, inner: Node<'_>) -> bool {
    outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte()
}

/// The nodes around `node`, from the inside out.
fn around(node: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(node.parent(), |node| node.parent())
}

/// The value inside parentheses, casts and `await`.
fn unwrapped(mut node: Node<'_>) -> Node<'_> {
    while matches!(
        node.kind(),
        "parenthesized_expression" | "non_null_expression" | "as_expression" | "await_expression"
    ) {
        let Some(inner) = parts(node).first().copied() else {
            break;
        };
        node = inner;
    }
    node
}

fn callee_of(call: Node<'_>) -> Option<Node<'_>> {
    call.child_by_field_name("function")
        .or_else(|| call.child_by_field_name("constructor"))
}

/// The last name of a callee: `redirect` of `res.redirect`.
fn callee_name<'a>(call: Node<'a>, source: &'a str) -> &'a str {
    let name = callee_of(call).map(|callee| match callee.child_by_field_name("property") {
        Some(property) => property,
        None => callee,
    });
    name.map_or("", |name| text_of(name, source))
}

fn arguments(call: Node<'_>) -> Vec<Node<'_>> {
    match call.child_by_field_name("arguments") {
        // sql`…`
        Some(args) if args.kind() == "template_string" => vec![args],
        Some(args) => parts(args),
        None => Vec::new(),
    }
}

fn parameters(function: Node<'_>) -> Vec<Node<'_>> {
    match function.child_by_field_name("parameters") {
        Some(all) => parts(all),
        None => function
            .child_by_field_name("parameter")
            .into_iter()
            .collect(),
    }
}

/// The module of `require('path')`.
fn required<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let call = unwrapped(node);
    let callee = callee_of(call).map(|callee| text_of(callee, source));
    if call.kind() != "call_expression" || callee != Some("require") {
        return None;
    }
    let module = *arguments(call).first()?;
    Some(text_of(module, source).trim_matches(['"', '\'']))
}

/// The names that `import a, { b as c } from …` makes known.
fn imported_names<'a>(clause: Node<'a>, source: &'a str, out: &mut Vec<&'a str>) {
    for part in parts(clause) {
        match part.kind() {
            "identifier" => out.push(text_of(part, source)),
            "import_specifier" => {
                let name = part.child_by_field_name("alias");
                let name = name.or_else(|| part.child_by_field_name("name"));
                out.extend(name.map(|name| text_of(name, source)));
            }
            _ => imported_names(part, source, out),
        }
    }
}

/// Whether the function `name` of a library hands on what it gets.
fn hands_on(module: &str, name: &str) -> bool {
    match module.trim_start_matches("node:") {
        "path" | "path/posix" | "path/win32" => matches!(
            name,
            "dirname" | "join" | "normalize" | "relative" | "resolve" | "toNamespacedPath"
        ),
        "qs" | "query-string" | "querystring" | "querystringify" => {
            matches!(name, "decode" | "extract" | "parse" | "unescape")
        }
        "url" => matches!(name, "format" | "parse" | "resolve"),
        "fs" | "fs/promises" | "fs-extra" | "graceful-fs" => name.starts_with("realpath"),
        _ => false,
    }
}

/// A pattern whose only group takes any text: `(.*)` or `([^&]*)`.
fn has_open_group(pattern: &str) -> bool {
    let count = |text: &str| pattern.matches(text).count();
    if count("(").saturating_sub(count("(?") + count("\\(")) != 1 {
        return false;
    }
    let any = ["(.*)", "(.+)", "(.*?)", "(.+?)"];
    any.iter().any(|group| pattern.contains(group))
        || pattern.split_once("([^").is_some_and(|(_, set)| {
            let (set, rest) = set.split_once(']').unwrap_or((set, ""));
            let ends = ["*)", "+)", "*?)", "+?)"];
            ends.iter().any(|end| rest.starts_with(end))
                && set.chars().all(|c| "&#;=?$,\\s\"' ".contains(c))
        })
}

/// `function go()`, `const go = () => …`, `exports.go = () => …`, `{ go: () => … }`.
fn function_name<'a>(function: Node<'a>, source: &'a str) -> Option<&'a str> {
    let name = function.child_by_field_name("name").or_else(|| {
        let parent = function.parent()?;
        match parent.kind() {
            "variable_declarator" => parent.child_by_field_name("name"),
            "pair" => parent.child_by_field_name("key"),
            "assignment_expression" => {
                let left = parent.child_by_field_name("left")?;
                left.child_by_field_name("property").or(Some(left))
            }
            _ => None,
        }
    })?;
    Some(text_of(name, source))
}

/// The names in a pattern, each with its way through the value.
fn names_in<'a>(
    pattern: Node<'a>,
    path: String,
    source: &'a str,
    out: &mut Vec<(&'a str, String)>,
) {
    match pattern.kind() {
        "identifier" => out.push((text_of(pattern, source), path)),
        "shorthand_property_identifier_pattern" => {
            let name = text_of(pattern, source);
            out.push((name, format!("{path}.{name}")));
        }
        "pair_pattern" => {
            let key = pattern.child_by_field_name("key");
            let key = key.map_or("", |key| text_of(key, source));
            let key = key.trim_matches(['"', '\'']);
            if let Some(value) = pattern.child_by_field_name("value") {
                names_in(value, format!("{path}.{key}"), source, out);
            }
        }
        "assignment_pattern" | "object_assignment_pattern" => {
            if let Some(left) = pattern.child_by_field_name("left") {
                names_in(left, path, source, out);
            }
        }
        "required_parameter" | "optional_parameter" => {
            if let Some(inner) = pattern.child_by_field_name("pattern") {
                names_in(inner, path, source, out);
            }
        }
        "array_pattern" => {
            // `[, second]` leaves out the first one.
            let mut index = 0;
            let mut cursor = pattern.walk();
            for item in pattern.children(&mut cursor) {
                if item.kind() == "," {
                    index += 1;
                } else if item.is_named() {
                    names_in(item, format!("{path}[{index}]"), source, out);
                }
            }
        }
        "object_pattern" | "rest_pattern" => {
            for item in parts(pattern) {
                names_in(item, path.clone(), source, out);
            }
        }
        _ => {}
    }
}

/// Everything the check needs to know about the file, in one walk.
fn collect<'a>(root: Node<'a>, source: &'a str, row: usize) -> Facts<'a> {
    let mut facts = Facts::default();
    let mut todo = vec![(root, root, root)];
    while let Some((node, function, block)) = todo.pop() {
        if node.start_position().row == row {
            facts.on_line.push(node);
        }
        note(node, function, block, source, &mut facts);
        let is_function = is_function_node(node.kind());
        let is_block = is_function
            || matches!(
                node.kind(),
                "statement_block" | "for_statement" | "for_in_statement" | "catch_clause"
            );
        let function = if is_function { node } else { function };
        let block = if is_block { node } else { block };
        let mut cursor = node.walk();
        let children: Vec<_> = node.named_children(&mut cursor).collect();
        todo.extend(children.into_iter().rev().map(|c| (c, function, block)));
    }
    facts
}

fn note<'a>(
    node: Node<'a>,
    function: Node<'a>,
    block: Node<'a>,
    source: &'a str,
    facts: &mut Facts<'a>,
) {
    let field = |name: &str| node.child_by_field_name(name);
    let mut bind = |pattern: Node<'a>, scope: Node<'a>, origin: Origin, value: Node<'a>| {
        let mut names = Vec::new();
        names_in(pattern, String::new(), source, &mut names);
        for (name, path) in names {
            facts.bindings.entry(name).or_default().push(Binding {
                scope,
                origin,
                node: value,
                path,
            });
        }
    };
    let mut test = |test: Option<Node<'a>>| {
        facts.conditions.extend(test.map(|test| Condition {
            test,
            owner: node,
            function,
        }));
    };
    match node.kind() {
        "variable_declarator" => {
            let (Some(name), value) = (field("name"), field("value")) else {
                return;
            };
            let var = node
                .parent()
                .is_some_and(|p| p.kind() == "variable_declaration");
            let scope = if var { function } else { block };
            let origin = value.map_or(Origin::Unknown, |_| Origin::Value);
            bind(name, scope, origin, value.unwrap_or(node));
            if let Some(value) = value {
                let mut names = Vec::new();
                names_in(name, String::new(), source, &mut names);
                if let Some(module) = required(value, source) {
                    let known = names.iter().map(|(name, _)| (*name, module));
                    facts.modules.extend(known);
                }
                let names = names.into_iter().map(|(name, _)| (name, value, function));
                facts.values.extend(names);
            }
        }
        "import_statement" => {
            let module = field("source").map_or("", |module| text_of(module, source));
            let module = module.trim_matches(['"', '\'']);
            let mut names = Vec::new();
            let clause = parts(node);
            let clause = clause.iter().find(|part| part.kind() == "import_clause");
            if let Some(clause) = clause {
                imported_names(*clause, source, &mut names);
            }
            let known = names.into_iter().map(|name| (name, module));
            facts.modules.extend(known);
        }
        "for_in_statement" => {
            if let (Some(left), Some(right)) = (field("left"), field("right")) {
                bind(left, node, Origin::Element, right);
            }
        }
        "catch_clause" => {
            if let Some(error) = field("parameter") {
                bind(error, node, Origin::Unknown, error);
            }
        }
        "assignment_expression" | "augmented_assignment_expression" => {
            let left = field("left").filter(|left| left.kind() == "identifier");
            if let Some(left) = left {
                let name = text_of(left, source);
                facts.writes.entry(name).or_default().push(node);
            }
        }
        "if_statement" | "while_statement" | "do_statement" | "ternary_expression" => {
            test(field("condition"));
        }
        "switch_statement" => test(field("value")),
        "binary_expression" => {
            let operator = field("operator").map_or("", |o| o.kind());
            if matches!(operator, "&&" | "||") {
                test(field("left"));
            }
        }
        "call_expression" => {
            let name = callee_name(node, source);
            facts.calls.entry(name).or_default().push(node);
        }
        "expression_statement" => {
            let call = parts(node).first().map(|inner| unwrapped(*inner));
            if let Some(call) = call.filter(|call| call.kind() == "call_expression") {
                facts.dropped.push((call, function));
            }
        }
        kind if is_function_node(kind) => {
            for param in parameters(node) {
                bind(param, node, Origin::Parameter, param);
            }
            if let Some(name) = function_name(node, source) {
                facts.functions.entry(name).or_default().push(node);
            }
        }
        _ => {}
    }
}

/// How a condition uses a value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// Only whether there is one: `!next`, `next === undefined`, `typeof next`.
    Presence,
    /// It is compared, or handed to a function on its own.
    Test,
    /// It is one entry of an object or a text.
    Data,
}

struct Look<'a> {
    source: &'a str,
    root: Node<'a>,
    kind: Kind,
    /// The value is the target of a link, where the scheme alone can be the danger.
    link: bool,
    svelte: bool,
    facts: Facts<'a>,
    steps: Cell<u32>,
}

impl<'a> Look<'a> {
    fn text(&self, node: Node<'a>) -> &'a str {
        text_of(node, self.source)
    }

    fn plain(&self, node: Node<'a>) -> String {
        plain(self.text(node))
    }

    /// The most that is known about a value the dangerous call on the line gets.
    fn sinks(&self) -> Seen {
        let mut all = Seen::Nothing;
        let mut look = |sink: Node<'a>, value: Node<'a>| {
            let at = At {
                frame: None,
                until: sink.end_byte(),
                before: sink.end_byte(),
                since: 0,
                depth: 0,
            };
            all = all.or(self.trace(value, at));
        };
        let mut found = false;
        for &node in &self.facts.on_line {
            let values = match node.kind() {
                "call_expression" | "new_expression" => self.catalog_values(node),
                "assignment_expression" | "augmented_assignment_expression" => {
                    self.written_values(node)
                }
                "jsx_attribute" => {
                    let inner = parts(node);
                    let name = inner.first().map_or("", |name| self.text(*name));
                    let sink = LINK_ATTRIBUTES.contains(&name);
                    inner.into_iter().skip(1).filter(|_| sink).collect()
                }
                _ => continue,
            };
            found |= !values.is_empty();
            values.into_iter().for_each(|value| look(node, value));
        }
        if found {
            return all;
        }
        // A call the catalog does not know by name, or one entry of its options.
        for &node in &self.facts.on_line {
            if node.kind() == "pair" {
                let key = node.child_by_field_name("key");
                if key.is_some_and(|key| self.is_key(key)) {
                    if let Some(value) = node.child_by_field_name("value") {
                        found = true;
                        look(node, value);
                    }
                }
                continue;
            }
            if !matches!(node.kind(), "call_expression" | "new_expression") || is_nested(node) {
                continue;
            }
            found = true;
            let count = if self.kind == Kind::Ssrf {
                1
            } else {
                usize::MAX
            };
            let args = arguments(node).into_iter().take(count);
            args.for_each(|value| look(node, value));
        }
        if found {
            return all;
        }
        for &node in &self.facts.on_line {
            let value = match node.kind() {
                "return_statement" => parts(node).first().copied(),
                "variable_declarator" => node.child_by_field_name("value"),
                "arrow_function" => node.child_by_field_name("body"),
                _ => None,
            };
            if let Some(value) = value {
                look(node, value);
            }
        }
        all
    }

    /// The entry of the sink catalog for `call`, as if every argument held input.
    fn catalog_hit(&self, call: Node<'a>) -> Option<FrameworkSinkHit> {
        let callee = callee_of(call)?;
        let args = arguments(call);
        let values: Vec<AbstractValue> = args
            .iter()
            .map(|arg| match arg.kind() {
                "string" => {
                    let text = self.text(*arg).trim_matches(['"', '\'']);
                    AbstractValue::ConstStr(text.to_owned())
                }
                "number" => self
                    .text(*arg)
                    .parse()
                    .map_or(AbstractValue::Clean, AbstractValue::ConstInt),
                _ => AbstractValue::Tainted,
            })
            .collect();
        let (name, raw) = (callee_name(call, self.source), self.text(call));
        let callee_text = self.text(callee);
        js_ts::match_jsts_sink(callee_text, name, &values, raw).or_else(|| {
            self.svelte
                .then(|| svelte::match_svelte_sink(callee_text, name, &values, raw))?
        })
    }

    /// The arguments that matter when `call` is a known dangerous call of this kind.
    fn catalog_values(&self, call: Node<'a>) -> Vec<Node<'a>> {
        let hit = self.catalog_hit(call);
        let Some(hit) = hit.filter(|hit| self.kind.cwes().contains(&hit.cwe)) else {
            return Vec::new();
        };
        let args = arguments(call);
        match hit.scope {
            SinkArgScope::Index(at) => args.into_iter().skip(at).take(1).collect(),
            SinkArgScope::FirstN(count) => args.into_iter().take(count).collect(),
            SinkArgScope::From(at) => args.into_iter().skip(at).collect(),
            SinkArgScope::Last => args.last().copied().into_iter().collect(),
            SinkArgScope::Receiver => callee_of(call)
                .and_then(|callee| callee.child_by_field_name("object"))
                .into_iter()
                .collect(),
            SinkArgScope::All | SinkArgScope::Unconditional => args,
        }
    }

    /// What `el.innerHTML = value` writes. For `all[key][name] = value` the keys are what counts.
    fn written_values(&self, write: Node<'a>) -> Vec<Node<'a>> {
        let left = write.child_by_field_name("left");
        if self.kind != Kind::Prototype {
            let known = left.is_some_and(|left| left.kind() != "identifier");
            let value = write.child_by_field_name("right");
            // `page = await fetch(url)`: the call is the dangerous part.
            let own = value.filter(|value| known || !holds_call(*value));
            return own.into_iter().collect();
        }
        let mut keys = Vec::new();
        let mut target = left;
        while let Some(node) = target {
            keys.extend(node.child_by_field_name("index"));
            target = node.child_by_field_name("object");
        }
        keys
    }

    /// A value in the markup of a Vue or Svelte file: input itself, or a name set in the script.
    fn markup(&self, text: &str) -> Seen {
        let direct = [
            "searchParams.get(",
            "location.hash",
            "location.search",
            "req.query",
            "route.query",
            "route.params",
            "page.params",
        ];
        if direct.iter().any(|input| text.contains(input)) {
            return Seen::Input;
        }
        let at = At {
            frame: None,
            until: self.source.len(),
            before: self.source.len(),
            since: 0,
            depth: 0,
        };
        text.split(|c| !is_word(c))
            .filter(|word| self.facts.bindings.contains_key(*word))
            .map(|word| self.named(word, self.root, at, true))
            .fold(Seen::Nothing, Seen::or)
    }

    /// Whether the entry `key` of an object matters for this kind of alert.
    fn is_key(&self, key: Node<'a>) -> bool {
        let name = self
            .text(key)
            .trim_matches(['"', '\''])
            .to_ascii_lowercase();
        match self.kind {
            Kind::Redirect | Kind::Ssrf => TARGET_KEYS.contains(&name.as_str()),
            Kind::Xss => MARKUP_KEYS.contains(&name.as_str()),
            Kind::Path | Kind::Sql | Kind::Prototype => true,
        }
    }

    fn trace(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let steps = self.steps.get();
        if steps == 0 || at.depth >= MAX_DEPTH {
            return Seen::Unclear(TOO_LONG);
        }
        self.steps.set(steps - 1);
        let at = At {
            depth: at.depth + 1,
            ..at
        };
        let field = |name: &str| {
            node.child_by_field_name(name)
                .map_or(Seen::Nothing, |part| self.trace(part, at))
        };
        match node.kind() {
            "parenthesized_expression"
            | "non_null_expression"
            | "as_expression"
            | "satisfies_expression"
            | "await_expression"
            | "spread_element"
            | "jsx_expression" => {
                let inner = parts(node).first().copied();
                inner.map_or(Seen::Nothing, |inner| self.trace(inner, at))
            }
            "type_assertion" | "sequence_expression" => {
                let last = parts(node).last().copied();
                last.map_or(Seen::Nothing, |last| self.trace(last, at))
            }
            "assignment_expression" => field("right"),
            "ternary_expression" => field("consequence").or(field("alternative")),
            "binary_expression" => {
                match node
                    .child_by_field_name("operator")
                    .map_or("", |o| o.kind())
                {
                    "+" => self.built(node, at),
                    "||" | "??" => field("left").or(field("right")),
                    "&&" => field("right"),
                    _ => Seen::Nothing,
                }
            }
            "template_string" => self.built(node, at),
            "identifier" | "shorthand_property_identifier" => {
                self.named(self.text(node), node, at, true)
            }
            "member_expression" => self.member(node, at),
            "subscript_expression" => self.element(node, at),
            "call_expression" => self.call(node, at),
            "new_expression" => self.created(node, at),
            "array" => self.any(&parts(node), at),
            "object" => {
                let entries = parts(node).into_iter().filter_map(|entry| {
                    let key = entry.child_by_field_name("key");
                    match entry.kind() {
                        "pair" if self.is_key(key?) => entry.child_by_field_name("value"),
                        "shorthand_property_identifier" if self.is_key(entry) => Some(entry),
                        "spread_element" => Some(entry),
                        _ => None,
                    }
                });
                self.any(&entries.collect::<Vec<_>>(), at)
            }
            _ => Seen::Nothing,
        }
    }

    fn any(&self, nodes: &[Node<'a>], at: At<'_, 'a>) -> Seen {
        nodes
            .iter()
            .map(|node| self.trace(*node, at))
            .fold(Seen::Nothing, Seen::or)
    }

    /// The pieces of `a + b` or a template, in order.
    fn pieces(&self, node: Node<'a>, out: &mut Vec<Piece<'a>>) {
        let inner = unwrapped(node);
        match inner.kind() {
            "string" => out.push(Piece::Text(self.text(inner).trim_matches(['"', '\'']))),
            "template_string" => {
                let mut from = inner.start_byte() + 1;
                for part in parts(inner) {
                    if part.kind() != "template_substitution" {
                        continue;
                    }
                    let text = self.source.get(from..part.start_byte());
                    out.push(Piece::Text(text.unwrap_or("")));
                    out.extend(parts(part).first().map(|value| Piece::Value(*value)));
                    from = part.end_byte();
                }
                let rest = self.source.get(from..inner.end_byte().saturating_sub(1));
                out.push(Piece::Text(rest.unwrap_or("")));
            }
            "binary_expression"
                if inner
                    .child_by_field_name("operator")
                    .is_some_and(|o| o.kind() == "+") =>
            {
                // A long chain nests on the left side.
                let mut right = Vec::new();
                let mut left = inner;
                while left.kind() == "binary_expression"
                    && left
                        .child_by_field_name("operator")
                        .is_some_and(|o| o.kind() == "+")
                {
                    right.extend(left.child_by_field_name("right"));
                    match left.child_by_field_name("left") {
                        Some(next) => left = next,
                        None => break,
                    }
                }
                out.push(Piece::Value(left));
                out.extend(right.into_iter().rev().map(Piece::Value));
            }
            _ => out.push(Piece::Value(inner)),
        }
    }

    /// A text made of pieces. For an address, only what stands at its start picks the site.
    fn built(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let mut pieces = Vec::new();
        self.pieces(node, &mut pieces);
        let mut seen = Seen::Nothing;
        let mut lead = String::new();
        let mut settled = false;
        for (index, piece) in pieces.iter().enumerate() {
            let value = match piece {
                Piece::Text(text) => {
                    lead.push_str(text);
                    settled |= literal_fixes_origin(&lead);
                    continue;
                }
                Piece::Value(value) => *value,
            };
            if value.kind() == "string" {
                lead += self.text(value).trim_matches(['"', '\'']);
                settled |= literal_fixes_origin(&lead);
                continue;
            }
            let part = self.trace(value, at);
            if !self.kind.picks_site() {
                seen = seen.or(part);
                continue;
            }
            if part.carries() {
                return seen.or(if settled { Seen::Unclear(PREFIX) } else { part });
            }
            seen = seen.or(part);
            // `${scheme}://` leaves the site open.
            let scheme = match pieces.get(index + 1) {
                Some(Piece::Text(next)) => next.starts_with("://"),
                Some(Piece::Value(next)) => {
                    let next = self.text(*next).trim_matches(['"', '\'']);
                    next.starts_with("://")
                }
                None => false,
            };
            if scheme && lead.is_empty() {
                lead += "https";
            } else {
                settled = true;
            }
        }
        seen
    }

    /// The binding of `name` that `node` sees.
    fn binding(&self, name: &str, node: Node<'a>) -> Option<&Binding<'a>> {
        self.facts
            .bindings
            .get(name)?
            .iter()
            .filter(|binding| contains(binding.scope, node))
            .max_by_key(|binding| {
                let scope = binding.scope;
                (scope.start_byte(), std::cmp::Reverse(scope.end_byte()))
            })
    }

    /// The value of a name. `whole`: a test of any part of it counts.
    fn named(&self, name: &str, node: Node<'a>, at: At<'_, 'a>, whole: bool) -> Seen {
        let Some(binding) = self.binding(name, node) else {
            return Seen::Nothing;
        };
        let seen = self.bound(binding, name, node, at);
        if !seen.carries() {
            return seen;
        }
        // A test before the last assignment looked at another value.
        let writes = self.writes_before(binding, name, node, at);
        let sure = writes.iter().filter(|write| {
            let statement = write
                .parent()
                .filter(|p| p.kind() == "expression_statement");
            let block = statement.and_then(|statement| statement.parent());
            write.kind() == "assignment_expression"
                && block.is_some_and(|block| {
                    matches!(block.kind(), "program" | "statement_block") && contains(block, node)
                })
        });
        let since = sure.map(|write| write.start_byte()).max().unwrap_or(0);
        if self.is_checked(name, node, At { since, ..at }, whole) {
            return Seen::Unclear(CHECKED);
        }
        seen
    }

    /// The assignments to `name` that can have run before `node` is used.
    fn writes_before(
        &self,
        binding: &Binding<'a>,
        name: &str,
        node: Node<'a>,
        at: At<'_, 'a>,
    ) -> Vec<Node<'a>> {
        let writes = self.facts.writes.get(name).into_iter().flatten();
        writes
            .copied()
            .filter(|write| {
                let own = self.binding(name, *write);
                write.end_byte() <= at.before
                    && !contains(*write, node)
                    && own.is_some_and(|own| std::ptr::eq(own, binding))
            })
            .collect()
    }

    fn bound(&self, binding: &Binding<'a>, name: &str, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let mut writes = self.writes_before(binding, name, node, at);
        writes.sort_by_key(|write| std::cmp::Reverse(write.start_byte()));
        for write in writes {
            let at = At {
                before: write.start_byte(),
                ..at
            };
            let seen = write
                .child_by_field_name("right")
                .map_or(Seen::Nothing, |value| self.trace(value, at));
            let operator = write.child_by_field_name("operator");
            let replaces = operator.is_some_and(|operator| operator.kind() == "&&=");
            if replaces || write.kind() == "assignment_expression" {
                if !seen.carries() && self.may_not_run(write, name, node) {
                    continue;
                }
                return match seen {
                    Seen::Nothing => Seen::Unclear(REPLACED),
                    seen => seen,
                };
            }
            // `text += input`. The start of an address is what was there before.
            if seen.carries() && !self.kind.picks_site() {
                return seen;
            }
        }
        match binding.origin {
            Origin::Value => self.part(binding.node, &binding.path, at),
            Origin::Element => self.trace(binding.node, at),
            Origin::Parameter => self.parameter(binding, name, at),
            Origin::Unknown => Seen::Nothing,
        }
    }

    /// `if (!next) next = '/'`, or a write in a `try` block whose `catch` uses the name.
    fn may_not_run(&self, write: Node<'a>, name: &str, node: Node<'a>) -> bool {
        around(write).any(|outer| {
            let within = |field: &str, inner: Node<'a>| {
                outer
                    .child_by_field_name(field)
                    .is_some_and(|part| contains(part, inner))
            };
            match outer.kind() {
                "try_statement" => within("body", write) && within("handler", node),
                "if_statement" if within("consequence", write) => {
                    let test = outer.child_by_field_name("condition");
                    let test = test.map_or(String::new(), |test| self.plain(unwrapped(test)));
                    let missing = ["null", "undefined", "\"\""];
                    let is_missing = |rest: &str| missing.contains(&rest.trim_start_matches('='));
                    let no_text = |rest: &str| rest.starts_with("!==\"string\"");
                    let kind = test.strip_prefix("typeof");
                    test.strip_prefix('!') == Some(name)
                        || test.strip_prefix(name).is_some_and(is_missing)
                        || kind.and_then(|t| t.strip_prefix(name)).is_some_and(no_text)
                }
                _ => false,
            }
        })
    }

    /// The part `path` of `value`, as a pattern takes it out.
    fn part(&self, value: Node<'a>, path: &str, at: At<'_, 'a>) -> Seen {
        if path.is_empty() {
            return self.trace(value, at);
        }
        if let Some(entry) = self.entry(value, first_part(path)) {
            return self.trace(entry, at);
        }
        let text = format!("{}{path}", self.plain(value));
        if let Some(seen) = self.request_member(&text, value, at) {
            return seen;
        }
        let key = path.rfind(['.', '[']).map_or(path, |from| &path[from..]);
        self.trace(value, at).part(key.trim_start_matches('.'))
    }

    /// The value of `key` when `object` is written out as `{ key: value }`.
    fn entry(&self, object: Node<'a>, key: &str) -> Option<Node<'a>> {
        let object = unwrapped(object);
        if object.kind() != "object" {
            return None;
        }
        parts(object).into_iter().find_map(|entry| {
            let name = entry.child_by_field_name("key").unwrap_or(entry);
            if self.text(name).trim_matches(['"', '\'']) != key {
                return None;
            }
            entry.child_by_field_name("value").or(Some(entry))
        })
    }

    fn parameter(&self, binding: &Binding<'a>, name: &str, at: At<'_, 'a>) -> Seen {
        let (function, param) = (binding.scope, binding.node);
        let text = self.text(param);
        let handed = |names: Vec<String>| names.iter().any(|own| own == name);
        // `app.get('/a', ({ query }, res) => …)`
        let part = first_part(&binding.path);
        let sent = ["body", "cookies", "headers", "params", "query"];
        if sent.contains(&part) && self.is_handler(function) {
            return Seen::Input;
        }
        if !self.is_prop(binding, name) && !super::js_url::takes_request_options(text) {
            let of_request = js_ts::is_jsts_source_param(text)
                || handed(js_ts::jsts_source_destructured_bindings(text));
            let of_svelte = self.svelte
                && (svelte::is_svelte_source_param(text)
                    || handed(svelte::svelte_source_destructured_bindings(text)));
            if of_request || of_svelte {
                return Seen::Input;
            }
        }
        let params = parameters(function);
        let Some(index) = params.iter().position(|other| other.id() == param.id()) else {
            return Seen::Nothing;
        };
        let mut frame = at.frame;
        while let Some(inner) = frame {
            if inner.function.id() == function.id() {
                let arg = arguments(inner.call).get(index).copied();
                return arg.map_or(Seen::Nothing, |arg| {
                    let caller = At {
                        depth: at.depth,
                        ..inner.caller
                    };
                    self.part(arg, &binding.path, caller)
                });
            }
            frame = inner.caller.frame;
        }
        let list = function.parent().filter(|list| list.kind() == "arguments");
        if let Some(call) = list.and_then(|list| list.parent()) {
            return self.callback(call, index, at);
        }
        let Some(own) = function_name(function, self.source) else {
            return Seen::Nothing;
        };
        let calls = self.facts.calls.get(own).into_iter().flatten();
        let passed = calls
            .filter(|call| !contains(function, **call))
            .filter_map(|call| {
                let arg = arguments(*call).get(index).copied()?;
                let at = At {
                    frame: None,
                    until: call.end_byte(),
                    before: call.end_byte(),
                    since: 0,
                    depth: at.depth,
                };
                Some(self.part(arg, &binding.path, at))
            })
            .fold(Seen::Nothing, Seen::or);
        match passed {
            Seen::Nothing => Seen::Unclear(CALLER),
            seen => seen,
        }
    }

    /// The parameter `index` of a function that is handed to `call`.
    fn callback(&self, call: Node<'a>, index: usize, at: At<'_, 'a>) -> Seen {
        let name = callee_name(call, self.source);
        let first = arguments(call).first().map_or("", |arg| self.text(*arg));
        let event = first.trim_matches(['"', '\'']);
        let receiver = call
            .child_by_field_name("function")
            .and_then(|callee| callee.child_by_field_name("object"));
        match name {
            "forEach" | "map" | "filter" | "flatMap" | "some" | "every" | "find" | "then"
                if index == 0 =>
            {
                receiver.map_or(Seen::Nothing, |of| self.trace(of, at))
            }
            "on" | "once" | "addListener" | "addEventListener"
                if matches!(
                    event,
                    "message" | "data" | "field" | "file" | "part" | "entry" | "text"
                ) =>
            {
                Seen::Input
            }
            // `form.parse(req, (err, fields) => …)`
            "parse" if index > 0 && matches!(event, "req" | "request") => Seen::Input,
            _ => Seen::Nothing,
        }
    }

    /// What is known when `text` is a member that holds request data. `node` is where it starts.
    fn request_member(&self, text: &str, node: Node<'a>, at: At<'_, 'a>) -> Option<Seen> {
        let known = js_ts::is_jsts_source_member(text)
            || (self.svelte && svelte::is_svelte_source_member(text));
        let address = is_own_address(text);
        if !known || !self.is_of_request(node, address, at) {
            return None;
        }
        if self.kind == Kind::Path && super::js_flow::is_upload_location(text) {
            return Some(Seen::Unclear(UPLOAD));
        }
        Some(if self.is_checked(text, node, at, true) {
            Seen::Unclear(CHECKED)
        } else if address {
            Seen::Address
        } else {
            Seen::Input
        })
    }

    /// Whether the object at the start of `node` can be a request, and not a value that the program
    /// made. Many objects have a `path` or a `url`, so for these a declared type counts too.
    fn is_of_request(&self, node: Node<'a>, address: bool, at: At<'_, 'a>) -> bool {
        let mut base = unwrapped(node);
        while let Some(inner) = base
            .child_by_field_name("object")
            .or_else(|| base.child_by_field_name("function"))
        {
            base = unwrapped(inner);
        }
        if base.kind() == "new_expression" {
            return self.is_made_of_request(base, at);
        }
        if base.kind() != "identifier" {
            return true;
        }
        let Some(binding) = self.binding(self.text(base), base) else {
            return true;
        };
        if binding.origin == Origin::Parameter {
            let prop = self.is_prop(binding, self.text(base));
            return !prop && (!address || self.is_request_type(binding));
        }
        let value = unwrapped(binding.node);
        match value.kind() {
            _ if binding.origin != Origin::Value => true,
            "new_expression" => self.is_made_of_request(value, at),
            "object" | "array" | "string" | "template_string" | "number" => {
                !binding.path.is_empty()
            }
            _ => true,
        }
    }

    /// `new URL(request.url)`, and not an address or an object of the program.
    fn is_made_of_request(&self, created: Node<'a>, at: At<'_, 'a>) -> bool {
        matches!(
            callee_name(created, self.source),
            "URL" | "URLSearchParams" | "Request" | "NextRequest"
        ) && self.any(&arguments(created), at).carries()
    }

    fn is_request_type(&self, binding: &Binding<'a>) -> bool {
        // `({ request }: LoaderFunctionArgs) => …`
        if matches!(first_part(&binding.path), "req" | "request") {
            return true;
        }
        let Some(ty) = binding.node.child_by_field_name("type") else {
            return true;
        };
        let ty = self.text(ty).trim_start_matches(':').trim();
        let ty = ty.split(['<', ' ', '|', '[']).next().unwrap_or("");
        let ty = ty.rsplit('.').next().unwrap_or("");
        REQUEST_TYPES.contains(&ty) || self.is_handler(binding.scope)
    }

    /// A function that also gets the object to answer with.
    fn is_handler(&self, function: Node<'a>) -> bool {
        parameters(function).iter().any(|param| {
            let name = first_word(self.text(*param));
            matches!(
                name.trim_start_matches('_'),
                "res" | "response" | "reply" | "next" | "h"
            )
        })
    }

    /// Whether `name` is what a component gets from the code that shows it. Only a page also gets
    /// the parts of its address.
    fn is_prop(&self, binding: &Binding<'a>, name: &str) -> bool {
        let page = ["params", "query", "searchParams"];
        let own = function_name(binding.scope, self.source).unwrap_or("");
        let mut own = own.chars();
        let component = own.next().is_some_and(char::is_uppercase)
            && own.next().is_some_and(char::is_lowercase);
        component
            && !page.contains(&name)
            && !page.contains(&first_part(&binding.path))
            && !self.is_handler(binding.scope)
    }

    fn member(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let text = self.plain(node);
        if let Some(seen) = self.request_member(&text, node, at) {
            return seen;
        }
        let (Some(object), Some(key)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("property"),
        ) else {
            return Seen::Nothing;
        };
        let key = self.text(key);
        // Angular `@Input()` / signal `input()` component properties (`this.rawBanner`).
        if unwrapped(object).kind() == "this" && self.is_angular_input_field(node, key) {
            return self.unless_checked(&text, node, at);
        }
        // The name of a file as an archive gives it.
        if self.kind == Kind::Path && key == "entryName" {
            return self.unless_checked(&text, node, at);
        }
        let object = unwrapped(object);
        let seen = if object.kind() == "identifier" {
            let name = self.text(object);
            // `options.url` of `const options = { url: … }`
            let made = self.binding(name, object).filter(|binding| {
                binding.origin == Origin::Value
                    && binding.path.is_empty()
                    && !self.facts.writes.contains_key(name)
            });
            match made.and_then(|binding| self.entry(binding.node, key)) {
                Some(entry) => self.trace(entry, at),
                None => self.named(name, object, at, URL_PARTS.contains(&key)),
            }
        } else {
            self.trace(object, at)
        };
        if seen.carries() && self.is_checked(&text, node, at, true) {
            return Seen::Unclear(CHECKED);
        }
        seen.part(key)
    }

    /// True when `field` is declared with Angular `@Input(...)` or signal `input(...)` /
    /// `input.required(...)` on the enclosing class.
    fn is_angular_input_field(&self, node: Node<'a>, field: &str) -> bool {
        let mut cur = node.parent();
        while let Some(n) = cur {
            if matches!(n.kind(), "class_declaration" | "class") {
                let Some(body) = n.child_by_field_name("body") else {
                    return false;
                };
                let mut c = body.walk();
                for member in body.named_children(&mut c) {
                    if !matches!(
                        member.kind(),
                        "public_field_definition" | "field_definition"
                    ) {
                        continue;
                    }
                    let Some(name_n) = member.child_by_field_name("name") else {
                        continue;
                    };
                    if self.text(name_n).trim() != field {
                        continue;
                    }
                    let mut mc = member.walk();
                    let has_input_dec = member.named_children(&mut mc).any(|ch| {
                        ch.kind() == "decorator" && self.text(ch).trim_start().starts_with("@Input")
                    });
                    if has_input_dec {
                        return true;
                    }
                    if let Some(val) = member
                        .child_by_field_name("value")
                        .filter(|v| v.kind() == "call_expression")
                    {
                        let callee = val
                            .child_by_field_name("function")
                            .map(|f| self.text(f).trim())
                            .unwrap_or("");
                        let bare = callee.split('<').next().unwrap_or(callee).trim();
                        if matches!(bare, "input" | "input.required") {
                            return true;
                        }
                    }
                }
                return false;
            }
            cur = n.parent();
        }
        false
    }

    /// `list[0]`, `req.query['next']` or `TARGETS[name]`.
    fn element(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let (Some(object), Some(index)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("index"),
        ) else {
            return Seen::Nothing;
        };
        let seen = self.trace(object, at);
        if seen.carries() {
            if self.is_checked(&self.plain(node), node, at, true) {
                return Seen::Unclear(CHECKED);
            }
            return seen.part(&format!("[{}]", self.text(index)));
        }
        match self.trace(index, at) {
            Seen::Nothing => seen,
            _ => Seen::Unclear(LOOKUP),
        }
    }

    fn created(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let args = arguments(node);
        let value = |index: usize| {
            args.get(index)
                .map_or(Seen::Nothing, |arg| self.trace(*arg, at))
        };
        match callee_name(node, self.source) {
            "URL" => match value(0) {
                seen if seen.carries() && self.kind == Kind::Xss => Seen::Unclear(ESCAPED),
                // `//other.site/` in a request line replaces the site of the base.
                Seen::Address if self.kind == Kind::Ssrf && args.len() > 1 => Seen::Input,
                Seen::Nothing => value(1),
                seen => seen,
            },
            "String" | "URLSearchParams" | "Request" | "Map" | "Set" => value(0),
            _ => match self.any(&args, at) {
                Seen::Nothing => Seen::Nothing,
                _ => Seen::Unclear(UNREAD),
            },
        }
    }

    fn call(&self, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        let Some(callee) = node.child_by_field_name("function") else {
            return Seen::Nothing;
        };
        let (name, target) = (callee_name(node, self.source), self.plain(callee));
        // Many projects have a hook of their own with the name of the router's.
        let module = self.facts.modules.get(target.as_str());
        let routers = ["router", "solid", "tanstack", "wouter"];
        let foreign = target == "useSearch"
            && module.is_some_and(|module| !routers.iter().any(|own| module.contains(own)));
        let reads = js_ts::is_jsts_source_call(&target, name)
            || (self.svelte && svelte::is_svelte_source_call(&target, name));
        let reads = reads && !foreign;
        if reads && self.is_of_request(callee, false, at) {
            if self.is_checked(&self.plain(node), node, at, true) {
                return Seen::Unclear(CHECKED);
            }
            return match name {
                "url" | "completeUrl" | "absUrl" | "getRequestURL" | "useLocation" => Seen::Address,
                _ => Seen::Input,
            };
        }
        let args = arguments(node);
        let receiver = callee.child_by_field_name("object");
        // Angular 17+ signal input read (`this.rawBanner()`).
        if args.is_empty()
            && receiver.is_some_and(|r| unwrapped(r).kind() == "this")
            && self.is_angular_input_field(node, name)
        {
            return self.unless_checked(&self.plain(node), node, at);
        }
        if self.is_pasted_markup(name, receiver, &args) {
            return self.unless_checked(&self.plain(node), node, at);
        }
        if let Some(text) = self.matched_text(node) {
            return self.trace(text, at);
        }
        if let Some(function) = self.local_function(&target, name) {
            return self.returned(function, node, at);
        }
        let library = receiver.and_then(|of| self.library(of));
        let kept = match target.as_str() {
            "JSON.stringify" => self.kind != Kind::Xss || self.is_markup_entry(node),
            "encodeURI" => !matches!(self.kind, Kind::Xss | Kind::Sql),
            "escape" => self.kind == Kind::Path,
            target => PASSING_CALLS.contains(&target),
        };
        if kept || library.is_some_and(|module| hands_on(module, name)) {
            return self.any(&args, at);
        }
        let mut on = receiver.map_or(Seen::Nothing, |of| self.trace(of, at));
        if PASSING_METHODS.contains(&name) && receiver.is_some() {
            if on == Seen::Address && self.cuts_query(name, &args) {
                return Seen::Input;
            }
            if name == "join" {
                on = on.or(receiver.map_or(Seen::Nothing, |list| self.pushed(list, at)));
            }
            if on.carries() {
                return on;
            }
            if matches!(name, "concat" | "replace" | "replaceAll" | "join") {
                return on.or(self.any(&args, at));
            }
        }
        match on.or(self.any(&args, at)) {
            Seen::Nothing => Seen::Nothing,
            Seen::Unclear(why) => Seen::Unclear(why),
            _ => Seen::Unclear(UNREAD),
        }
    }

    fn unless_checked(&self, path: &str, node: Node<'a>, at: At<'_, 'a>) -> Seen {
        if self.is_checked(path, node, at, true) {
            Seen::Unclear(CHECKED)
        } else {
            Seen::Input
        }
    }

    /// The module behind `path` in `path.join(…)`.
    fn library(&self, object: Node<'a>) -> Option<&'a str> {
        let object = unwrapped(object);
        let module = self.facts.modules.get(self.text(object)).copied();
        module.or_else(|| required(object, self.source))
    }

    /// `event.clipboardData.getData('text/html')`: a page that somebody copied from can write it.
    fn is_pasted_markup(&self, name: &str, receiver: Option<Node<'a>>, args: &[Node<'a>]) -> bool {
        let holds = |of: Node<'a>| {
            let of = self.plain(of);
            of.ends_with("clipboardData") || of.ends_with("dataTransfer")
        };
        name == "getData"
            && self.kind == Kind::Xss
            && receiver.is_some_and(holds)
            && args
                .first()
                .is_some_and(|format| self.text(*format).contains("html"))
    }

    /// `{ __html: JSON.stringify(data) }`, where nothing escapes a `<`.
    fn is_markup_entry(&self, value: Node<'a>) -> bool {
        let entry = value.parent().filter(|entry| entry.kind() == "pair");
        entry
            .and_then(|entry| entry.child_by_field_name("key"))
            .is_some_and(|key| self.text(key) == "__html")
    }

    /// `href.substring(href.indexOf('?') + 1)` leaves the part that a visitor writes.
    fn cuts_query(&self, name: &str, args: &[Node<'a>]) -> bool {
        let from = args.first().map_or(String::new(), |from| self.plain(*from));
        matches!(name, "slice" | "substr" | "substring")
            && from.contains("ndexOf(")
            && ["\"?", "\"#", "=\""]
                .iter()
                .any(|start| from.contains(start))
    }

    /// The text that `/next=(.*)/.exec(text)` or `text.match(…)` takes a part of, when the
    /// pattern lets every part through.
    fn matched_text(&self, call: Node<'a>) -> Option<Node<'a>> {
        let name = callee_name(call, self.source);
        if call.kind() != "call_expression" || !matches!(name, "exec" | "match") {
            return None;
        }
        let object = callee_of(call)?.child_by_field_name("object")?;
        let first = *arguments(call).first()?;
        let (pattern, text) = if name == "exec" {
            (object, first)
        } else {
            (first, object)
        };
        let mut pattern = unwrapped(pattern);
        for _ in 0..4 {
            pattern = match pattern.kind() {
                "regex" | "string" => {
                    return has_open_group(self.text(pattern)).then_some(text);
                }
                "new_expression" | "call_expression"
                    if callee_name(pattern, self.source) == "RegExp" =>
                {
                    unwrapped(*arguments(pattern).first()?)
                }
                "identifier" => {
                    let name = self.text(pattern);
                    let binding = self.binding(name, pattern)?;
                    let fixed = binding.origin == Origin::Value
                        && binding.path.is_empty()
                        && !self.facts.writes.contains_key(name);
                    fixed.then(|| unwrapped(binding.node))?
                }
                _ => return None,
            };
        }
        None
    }

    /// What `list.push(…)` added to the list before it is joined to one text.
    fn pushed(&self, list: Node<'a>, at: At<'_, 'a>) -> Seen {
        let name = self.text(list);
        let own = self.binding(name, list);
        let Some(own) = own.filter(|_| list.kind() == "identifier" && !self.kind.picks_site())
        else {
            return Seen::Nothing;
        };
        let calls = self.facts.calls.get("push").into_iter().flatten();
        calls
            .filter(|call| {
                let of = callee_of(**call).and_then(|callee| callee.child_by_field_name("object"));
                call.end_byte() <= at.before
                    && of.is_some_and(|of| {
                        let same = self.binding(name, of);
                        self.text(of) == name && same.is_some_and(|same| std::ptr::eq(same, own))
                    })
            })
            .map(|call| {
                let at = At {
                    before: call.start_byte(),
                    ..at
                };
                self.any(&arguments(*call), at)
            })
            .fold(Seen::Nothing, Seen::or)
    }

    /// The one function of this file that `go(…)` or `this.go(…)` calls.
    fn local_function(&self, target: &str, name: &str) -> Option<Node<'a>> {
        let owner = target.strip_suffix(name)?;
        let own = matches!(
            owner,
            "" | "this." | "self." | "exports." | "module.exports."
        );
        // A method of some object is not what `go(…)` calls.
        let fits = |function: &&Node<'a>| {
            let parent = function.parent().map_or("", |parent| parent.kind());
            !owner.is_empty()
                || parent == "variable_declarator"
                || function.kind().ends_with("function_declaration")
        };
        let mut all = self.facts.functions.get(name)?.iter().filter(fits);
        match (all.next(), all.next()) {
            (Some(function), None) if own => Some(*function),
            _ => None,
        }
    }

    /// What `function` answers to `call`.
    fn returned(&self, function: Node<'a>, call: Node<'a>, at: At<'_, 'a>) -> Seen {
        let frame = Frame {
            function,
            call,
            caller: at,
        };
        let Some(body) = function.child_by_field_name("body") else {
            return Seen::Nothing;
        };
        let answer = |value: Node<'a>| {
            let at = At {
                frame: Some(&frame),
                until: value.end_byte(),
                before: value.end_byte(),
                since: 0,
                depth: at.depth + 2,
            };
            self.trace(value, at)
        };
        if body.kind() != "statement_block" {
            return answer(body);
        }
        let mut seen = Seen::Nothing;
        let mut todo = vec![body];
        while let Some(node) = todo.pop() {
            if is_function_node(node.kind()) {
                continue;
            }
            let children = parts(node);
            if node.kind() == "return_statement" {
                seen = children
                    .first()
                    .map_or(seen, |value| seen.or(answer(*value)));
            } else {
                todo.extend(children);
            }
        }
        seen
    }

    /// Whether `path`, a name or a member as [`plain`] writes it, may have been checked before.
    /// `whole` is false for the owner of a member: tests of its other members do not count.
    fn is_checked(&self, path: &str, node: Node<'a>, at: At<'_, 'a>, whole: bool) -> bool {
        let before = |test: Node<'a>, function: Node<'a>| {
            (at.since..at.until).contains(&test.start_byte())
                && contains(function, node)
                && !contains(test, node)
        };
        let base = first_word(path);
        for condition in &self.facts.conditions {
            let (test, owner) = (condition.test, condition.owner);
            if !before(test, condition.function) || !self.text(test).contains(base) {
                continue;
            }
            let switch = owner.kind() == "switch_statement";
            let place = self.place(owner, node, at);
            let mut leaves = Vec::new();
            leaves_of(test, &mut leaves);
            let tests = leaves
                .into_iter()
                .any(|leaf| match self.usage(leaf, path, whole) {
                    Some(Use::Presence) => switch,
                    Some(_) => !self.lets_through(leaf, place, path, whole),
                    None => false,
                });
            if tests && self.decides(owner, node, at) {
                return true;
            }
        }
        let handed = self.facts.dropped.iter().any(|(call, function)| {
            before(*call, *function)
                && arguments(*call)
                    .iter()
                    .any(|arg| self.is_value(*arg, path, whole))
                && !self.only_uses(*call)
        });
        handed || self.result_is_tested(path, node, at, whole)
    }

    /// A call that stores, sends or prints a value. A dangerous call is no check of it either.
    fn is_harmless(&self, call: Node<'a>) -> bool {
        let owner = callee_of(call).and_then(|callee| callee.child_by_field_name("object"));
        let owner = owner.map_or("", |owner| self.text(owner));
        HARMLESS_CALLS.contains(&callee_name(call, self.source))
            || matches!(owner, "res" | "response" | "reply" | "console" | "logger")
            || self.catalog_hit(call).is_some()
    }

    /// A call that gives nothing back and cannot stop what comes after it: a query, or a function
    /// of this file that never throws.
    fn only_uses(&self, call: Node<'a>) -> bool {
        if self.is_harmless(call) {
            return true;
        }
        let Some(callee) = callee_of(call) else {
            return false;
        };
        let owner = callee.child_by_field_name("object");
        if owner.is_some_and(|owner| DATABASES.contains(&self.text(owner))) {
            return true;
        }
        let name = callee_name(call, self.source);
        let own = self.local_function(&self.plain(callee), name);
        let body = own.and_then(|own| own.child_by_field_name("body"));
        body.is_some_and(|body| !self.can_stop(vec![body], &["throw_statement"]))
    }

    /// Whether running `code` can end more than itself, or can set something that is tested later.
    fn can_stop(&self, code: Vec<Node<'a>>, leaving: &[&str]) -> bool {
        let mut todo = code;
        while let Some(node) = todo.pop() {
            let stops = match node.kind() {
                "call_expression" => !self.goes_on(node),
                "assignment_expression" | "augmented_assignment_expression" => {
                    let left = node.child_by_field_name("left");
                    let part = left.and_then(|left| left.child_by_field_name("property"));
                    part.is_none_or(|part| !SHOWN_PARTS.contains(&self.text(part)))
                }
                "update_expression" => true,
                kind if is_function_node(kind) => continue,
                kind => leaving.contains(&kind),
            };
            if stops {
                return true;
            }
            todo.extend(parts(node));
        }
        false
    }

    /// Whether the code behind `call` surely runs. An answer ends the request for what would only
    /// write another one, and `redirect()` and `error()` of some frameworks throw.
    fn goes_on(&self, call: Node<'a>) -> bool {
        let owner = callee_of(call).and_then(|callee| callee.child_by_field_name("object"));
        let Some(owner) = owner else {
            let name = callee_name(call, self.source);
            return matches!(name, "$" | "jQuery")
                || (name != "redirect" && self.catalog_hit(call).is_some());
        };
        let answers = matches!(self.kind, Kind::Redirect | Kind::Xss)
            && matches!(first_word(self.text(owner)), "res" | "response" | "reply");
        !answers && self.is_harmless(call)
    }

    /// `const ok = check(next); if (!ok) …`, also when the test looks at something made from `ok`.
    fn result_is_tested(&self, path: &str, node: Node<'a>, at: At<'_, 'a>, whole: bool) -> bool {
        let base = first_word(path);
        let mut made: Vec<(&'a str, usize)> = Vec::new();
        for (name, value, function) in &self.facts.values {
            let text = self.text(*value);
            let from = |word: &str| text.contains(word);
            if *name == path
                || !(at.since..at.until).contains(&value.start_byte())
                || !(from(base) || made.iter().any(|(name, _)| from(name)))
                || !contains(*function, node)
                || contains(*value, node)
                || is_function_node(value.kind())
            {
                continue;
            }
            let mut leaves = Vec::new();
            leaves_of(*value, &mut leaves);
            let tests = |leaf: &Node<'a>| {
                self.usage(*leaf, path, whole) == Some(Use::Test) && !self.takes_part(*leaf)
            };
            let looks = |leaf: &Node<'a>| {
                made.iter()
                    .any(|(name, _)| self.usage(*leaf, name, true).is_some())
            };
            if leaves.iter().any(|leaf| tests(leaf) || looks(leaf)) {
                made.push((*name, value.start_byte()));
            }
        }
        !made.is_empty()
            && self.facts.conditions.iter().any(|condition| {
                let start = condition.test.start_byte();
                if start >= at.until || !contains(condition.function, node) {
                    return false;
                }
                let mut leaves = Vec::new();
                leaves_of(condition.test, &mut leaves);
                let tested = made.iter().any(|(name, set)| {
                    *set < start
                        && leaves
                            .iter()
                            .any(|leaf| self.usage(*leaf, name, true).is_some())
                });
                tested && self.decides(condition.owner, node, at)
            })
    }

    /// `/next=(.*)/.exec(text)[1]` takes a part of the text and does not test it.
    fn takes_part(&self, leaf: Node<'a>) -> bool {
        let mut call = leaf;
        while call.kind() == "subscript_expression" {
            let Some(object) = call.child_by_field_name("object") else {
                return false;
            };
            call = unwrapped(object);
        }
        self.matched_text(call).is_some()
    }

    /// Whether `owner` can keep `node` from being used: it stands in one of the branches, or a
    /// branch of an `if` before it can leave the function.
    fn decides(&self, owner: Node<'a>, node: Node<'a>, at: At<'_, 'a>) -> bool {
        let end = owner.end_byte();
        if contains(owner, node) || (owner.start_byte() < at.until && at.until <= end) {
            return true;
        }
        match owner.kind() {
            "ternary_expression" | "binary_expression" => false,
            "if_statement" => {
                let branches = ["consequence", "alternative"]
                    .iter()
                    .filter_map(|part| owner.child_by_field_name(part));
                self.can_stop(branches.collect(), LEAVING)
            }
            _ => true,
        }
    }

    /// True when `node` unconditionally exits the enclosing function (`return` or `throw`).
    fn always_exits(node: Node<'_>) -> bool {
        match node.kind() {
            "return_statement" | "throw_statement" => true,
            "statement_block" => {
                let mut c = node.walk();
                node.named_children(&mut c)
                    .filter(|ch| ch.kind() != "comment")
                    .last()
                    .is_some_and(Self::always_exits)
            }
            _ => false,
        }
    }

    /// The branch of `owner` that uses the value: `true` for the first one.
    fn place(&self, owner: Node<'a>, node: Node<'a>, at: At<'_, 'a>) -> Option<bool> {
        let inside = |branch: &str| {
            owner.child_by_field_name(branch).is_some_and(|part| {
                contains(part, node)
                    || (part.start_byte() < at.until && at.until <= part.end_byte())
            })
        };
        if inside("consequence") {
            return Some(true);
        }
        if inside("alternative") {
            return Some(false);
        }
        // When `if (cond) { return ...; }` has no `else` and its consequence unconditionally
        // exits, the fallthrough after it IS the `else` branch (`Some(false)`).
        if owner.kind() == "if_statement"
            && owner.child_by_field_name("alternative").is_none()
            && owner
                .child_by_field_name("consequence")
                .is_some_and(Self::always_exits)
        {
            return Some(false);
        }
        None
    }

    /// Whether the value is used at `place` although `leaf` tests it. In
    /// `if (!isLocal(next)) { redirect(next) }` the check failed, and
    /// `if (!next.startsWith('http')) return;` leaves the site open.
    fn lets_through(&self, leaf: Node<'a>, place: Option<bool>, path: &str, whole: bool) -> bool {
        // A test of a key is there to find the dangerous one.
        if self.kind == Kind::Prototype {
            return false;
        }
        let operator = |node: Node<'a>| {
            node.child_by_field_name("operator")
                .map_or("", |operator| operator.kind())
        };
        let refused = leaf.kind() == "unary_expression" && operator(leaf) == "!";
        let test = match leaf.child_by_field_name("argument") {
            Some(inner) if refused => unwrapped(inner),
            _ => leaf,
        };
        let negated = refused != matches!(operator(test), "!=" | "!==");
        // Without a branch around it, the value is used when `if (!test) return;` went on.
        let holds = place.map_or(negated, |first| first != negated);
        if holds {
            self.leaves_site_open(test)
        } else {
            place.is_some() && self.accepts(test, path, whole)
        }
    }

    /// `next.startsWith('https://')`
    fn leaves_site_open(&self, test: Node<'a>) -> bool {
        let start = arguments(test).first().copied();
        let Some(start) = start.filter(|start| start.kind() == "string") else {
            return false;
        };
        if self.link || !self.kind.picks_site() || callee_name(test, self.source) != "startsWith" {
            return false;
        }
        let start = self.text(start).trim_matches(['"', '\'']);
        match start {
            "http" | "https" => true,
            "/" => self.kind == Kind::Redirect,
            _ if start.starts_with("//") => !literal_fixes_origin(&format!("https:{start}")),
            _ => {
                let web = start.starts_with("http:") || start.starts_with("https:");
                web && !literal_fixes_origin(start)
            }
        }
    }

    /// Whether `test` holds only for values that are let in, so that a value that failed it was
    /// not checked.
    fn accepts(&self, test: Node<'a>, path: &str, whole: bool) -> bool {
        let text = self.text(test).to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        let own = ["internal", "local"];
        if has(REFUSING_WORDS) || (self.kind == Kind::Ssrf && has(&own)) {
            return false;
        }
        if test.kind() == "binary_expression" {
            // `url.origin === location.origin`
            let is_named = |side: &str| {
                test.child_by_field_name(side).is_some_and(|side| {
                    matches!(
                        unwrapped(side).kind(),
                        "identifier"
                            | "member_expression"
                            | "subscript_expression"
                            | "call_expression"
                    )
                })
            };
            let operator = test.child_by_field_name("operator");
            let operator = operator.map_or("", |operator| operator.kind());
            return matches!(operator, "==" | "===" | "!=" | "!==")
                && is_named("left")
                && is_named("right");
        }
        if test.kind() != "call_expression" {
            return false;
        }
        let (name, args) = (callee_name(test, self.source), arguments(test));
        match name {
            "includes" | "has" | "hasOwnProperty" | "hasOwn" => {
                args.iter().any(|arg| self.is_value(*arg, path, whole))
            }
            "startsWith" => args.first().is_some_and(|start| {
                let text = self.text(*start).trim_matches(['"', '\'']);
                match start.kind() {
                    "string" if self.kind.picks_site() => text == "/" || literal_fixes_origin(text),
                    "string" => text.len() > 1 && text.starts_with('/'),
                    _ => has(&["allow", "base", "dir", "home", "origin", "root", "safe"]),
                }
            }),
            _ => {
                let name = name.to_ascii_lowercase();
                let says = |words: &[&str]| words.iter().any(|word| name.contains(word));
                name.starts_with("check")
                    || name.starts_with("verify")
                    || says(ACCEPTING_WORDS)
                    || says(&own)
                    || name.contains("relative")
            }
        }
    }

    /// Whether `node` is the value `path` itself, or an object that it is a part of.
    fn is_value(&self, node: Node<'a>, path: &str, whole: bool) -> bool {
        if !self.text(node).starts_with(first_word(path)) {
            return false;
        }
        let text = self.plain(node);
        let is_owner = |parent: Node<'a>| {
            parent
                .child_by_field_name("object")
                .is_some_and(|object| object.id() == node.id())
        };
        let owner = node.parent().is_some_and(is_owner);
        if text == path {
            return whole || !owner;
        }
        !owner
            && !WHOLE_OBJECTS.contains(&text.as_str())
            && path
                .strip_prefix(text.as_str())
                .is_some_and(|rest| rest.starts_with(['.', '[']))
    }

    /// How `leaf`, one part of a condition, uses the value `path`.
    fn usage(&self, leaf: Node<'a>, path: &str, whole: bool) -> Option<Use> {
        let mut found = None;
        let mut todo = vec![leaf];
        while let Some(node) = todo.pop() {
            if is_function_node(node.kind()) {
                continue;
            }
            let expression = matches!(
                node.kind(),
                "identifier" | "member_expression" | "subscript_expression" | "call_expression"
            );
            if expression && self.is_value(node, path, whole) {
                match self.role(node, leaf) {
                    Use::Presence => found = found.or(Some(Use::Presence)),
                    Use::Data => found = Some(Use::Data),
                    Use::Test => return Some(Use::Test),
                }
                continue;
            }
            todo.extend(parts(node));
        }
        found
    }

    fn role(&self, mut node: Node<'a>, leaf: Node<'a>) -> Use {
        while node.id() != leaf.id() {
            let Some(parent) = node.parent() else {
                return Use::Presence;
            };
            let operator = parent
                .child_by_field_name("operator")
                .map_or("", |o| o.kind());
            match parent.kind() {
                "unary_expression" if operator != "!" => return Use::Presence,
                "parenthesized_expression"
                | "non_null_expression"
                | "as_expression"
                | "await_expression"
                | "unary_expression" => {}
                "binary_expression" => {
                    let other = ["left", "right"]
                        .iter()
                        .filter_map(|side| parent.child_by_field_name(side))
                        .find(|side| side.id() != node.id());
                    let other = other.map_or("", |other| self.text(other));
                    let left = parent.child_by_field_name("left");
                    let is_left = left.is_some_and(|left| left.id() == node.id());
                    let empty = matches!(
                        other,
                        "null" | "undefined" | "\"\"" | "''" | "true" | "false" | "void 0"
                    );
                    return match operator {
                        "==" | "===" | "!=" | "!==" if empty => Use::Presence,
                        // `key in object` asks for the value, `'a' in value` about it.
                        "in" if self.kind != Kind::Prototype && is_left => Use::Test,
                        "instanceof" | "in" => Use::Presence,
                        "+" => Use::Data,
                        _ => Use::Test,
                    };
                }
                "member_expression" => {
                    let key = parent.child_by_field_name("property");
                    let key = key.map_or("", |key| self.text(key));
                    // `https:` says nothing about the server that is asked.
                    if key == "length" || (key == "protocol" && self.kind == Kind::Ssrf) {
                        return Use::Presence;
                    }
                    if !URL_PARTS.contains(&key) {
                        return Use::Test;
                    }
                }
                "arguments" => {
                    let call = parent.parent();
                    return if call.is_some_and(|call| self.is_harmless(call)) {
                        Use::Presence
                    } else {
                        Use::Test
                    };
                }
                _ => return Use::Data,
            }
            node = parent;
        }
        Use::Presence
    }
}

enum Piece<'a> {
    Text(&'a str),
    Value(Node<'a>),
}

/// The parts of a test that `&&` and `||` join.
fn leaves_of<'a>(test: Node<'a>, out: &mut Vec<Node<'a>>) {
    let test = unwrapped(test);
    let operator = test
        .child_by_field_name("operator")
        .map_or("", |o| o.kind());
    if test.kind() != "binary_expression" || !matches!(operator, "&&" | "||") {
        out.push(test);
        return;
    }
    for side in ["left", "right"] {
        if let Some(side) = test.child_by_field_name(side) {
            leaves_of(side, out);
        }
    }
}

fn holds_call(node: Node<'_>) -> bool {
    matches!(unwrapped(node).kind(), "call_expression" | "new_expression")
}

/// Whether `call` is an argument of another call that starts on the same line.
fn is_nested(call: Node<'_>) -> bool {
    let row = call.start_position().row;
    around(call)
        .take_while(|node| !is_function_node(node.kind()) && node.start_position().row == row)
        .any(|node| node.kind() == "arguments")
}

#[cfg(test)]
mod tests {
    use super::ParsedFile;

    fn gap_in(path: &str, rule: &str, source: &str, line: u64) -> Option<&'static str> {
        let lines: Vec<String> = source.lines().map(str::to_owned).collect();
        ParsedFile::new(path, &lines).unwrap().gap(rule, line)
    }

    /// The reason for the last line but one of a handler with the lines `code`.
    fn gap(rule: &str, code: &str) -> Option<&'static str> {
        let source = format!("app.get('/a', async (req, res) => {{\n{code}\n}});\n");
        let line = code.lines().count() as u64 + 1;
        let script = gap_in("a.js", rule, &source, line);
        assert_eq!(script, gap_in("a.ts", rule, &source, line), "{code}");
        script
    }

    #[test]
    fn input_that_nothing_touches_is_proof() {
        for (rule, code) in [
            ("open-redirect", "res.redirect(req.query.next);"),
            (
                "open-redirect",
                "const next = req.query.next;\nconst to = next;\nres.redirect(to);",
            ),
            (
                "open-redirect",
                "const { next } = req.query;\nres.redirect(302, next);",
            ),
            (
                "open-redirect",
                "const { query: { next } } = req;\nres.redirect(next);",
            ),
            (
                "open-redirect",
                "res.redirect(`https://${req.query.host}/a`);",
            ),
            (
                "open-redirect",
                "res.redirect('//' + req.query.host + '/a');",
            ),
            (
                "open-redirect",
                "const to = new URL(req.query.next);\nres.redirect(to.href);",
            ),
            (
                "open-redirect",
                "let to = '/';\nif (req.query.next) to = req.query.next;\nres.redirect(to);",
            ),
            (
                "open-redirect",
                "let to = req.query.next;\nif (!to) to = '/';\nres.redirect(to);",
            ),
            ("ssrf", "const page = await fetch(req.body.url);"),
            ("open-redirect", "res.redirect(req.query.path);"),
            (
                "ssrf",
                "const answer = await fetch(new URL(req.url ?? '/', backend));",
            ),
            (
                "path-traversal",
                "fs.readFileSync(path.join(root, req.params.name));",
            ),
            (
                "path-traversal",
                "const file = root + '/' + req.params.name;\nfs.readFileSync(file);",
            ),
            ("xss", "res.send('<h1>' + req.query.q + '</h1>');"),
            (
                "xss",
                "const name = req.query.name;\nres.send(`Hello ${name}`);",
            ),
            (
                "sql-injection",
                "const sql = 'select * from a where b = ' + req.params.b;\ndb.query(sql);",
            ),
            (
                "prototype-pollution",
                "for (const k in req.body) { all[k] = req.body[k]; }",
            ),
        ] {
            assert_eq!(gap(rule, code), None, "{code}");
        }
    }

    #[test]
    fn a_question_whether_there_is_a_value_is_no_check() {
        for test in [
            "if (!next) return;",
            "if (next === undefined || next == null) return;",
            "if (typeof next !== 'string') return;",
            "if (!req.query.next) return;",
            "if (req.query.other !== 'a') return;",
            "if (next.length > 200) return;",
            "console.log(next);",
            "res.cookie('next', next);",
            "const found = await probe({ next });\nif (!found) return;",
            "if (!next.startsWith('http')) return;",
            "if (LIST.includes(next)) console.log('known');",
            "const known = LIST.includes(next);\nif (known) console.log('known');",
        ] {
            let code = format!("const next = req.query.next;\n{test}\nres.redirect(next);");
            assert_eq!(gap("open-redirect", &code), None, "{test}");
        }
        let source = "function a(req, res) {
  if (!isLocal(req.query.next)) {
    res.redirect(req.query.next);
  }
  if (!isExternal(req.query.to)) {
    res.redirect(req.query.to);
  }
}
";
        assert_eq!(gap_in("a.js", "open-redirect", source, 3), None);
        let checked = gap_in("a.js", "open-redirect", source, 6);
        assert_eq!(checked, Some(super::CHECKED));
    }

    #[test]
    fn a_value_that_may_be_checked_is_a_note() {
        for test in [
            "if (!isLocal(next)) return;",
            "if (next.startsWith('//')) return;",
            "if (!LIST.includes(next)) return;",
            "if (next !== allowed) return;",
            "if (LIST[next]) return;",
            "if (!isLocal(req.query.next)) return;",
            "switch (next) { default: }",
            "validate(next);",
            "await schema.check(req.query);",
            "const ok = isLocal(next);\nif (!ok) return;",
            "const page = await lookUp(next);\nif (!page) throw new Error();",
            "const page = lookUp(next);\nconst bad = !page.data;\nif (bad) return;",
            "if (next.startsWith('http')) return;",
            "if (!next.startsWith('https://a.com/')) return;",
            "if (!LIST.includes(next)) redirect('/');",
            "if (!LIST.includes(next)) res.redirect('/');",
            "let ok = false;\nif (LIST.includes(next)) ok = true;\nif (!ok) return;",
            "if (!(next in LIST)) return;",
        ] {
            let code = format!("const next = req.query.next;\n{test}\nres.redirect(next);");
            assert_eq!(gap("open-redirect", &code), Some(super::CHECKED), "{test}");
        }
        for (rule, code) in [
            (
                "open-redirect",
                "const to = new URL(req.query.next);\nif (to.host !== HOST) return;\nres.redirect(to.href);",
            ),
            (
                "open-redirect",
                "res.redirect(isLocal(req.query.next) ? req.query.next : '/');",
            ),
            (
                "path-traversal",
                "const file = path.join(root, req.params.name);\nif (!file.startsWith(root)) return;\nfs.readFileSync(file);",
            ),
            (
                "prototype-pollution",
                "for (const k in req.body) { if (k === '__proto__') continue; all[k] = req.body[k]; }",
            ),
        ] {
            assert_eq!(gap(rule, code), Some(super::CHECKED), "{code}");
        }
    }

    #[test]
    fn a_value_that_may_be_another_one_is_a_note() {
        for (rule, code, why) in [
            (
                "open-redirect",
                "res.redirect(TARGETS[req.query.next]);",
                super::LOOKUP,
            ),
            (
                "open-redirect",
                "res.redirect(pick(req.query.next));",
                super::UNREAD,
            ),
            (
                "open-redirect",
                "let to = req.query.next;\nto = pick();\nres.redirect(to);",
                super::REPLACED,
            ),
            (
                "open-redirect",
                "res.redirect('/page/' + req.query.next);",
                super::PREFIX,
            ),
            (
                "open-redirect",
                "res.redirect(`${base}/a?b=${req.query.next}`);",
                super::PREFIX,
            ),
            (
                "open-redirect",
                "res.redirect(req.originalUrl);",
                super::OWN_ADDRESS,
            ),
            (
                "open-redirect",
                "const to = new URL('/a', BASE);\nres.redirect(to.href);",
                super::NO_INPUT,
            ),
            (
                "ssrf",
                "const page = await fetch(settings.url);",
                super::NO_INPUT,
            ),
            (
                "path-traversal",
                "fs.readFileSync(req.file.path);",
                super::UPLOAD,
            ),
            (
                "prototype-pollution",
                "for (const k in plugin) { all[k] = plugin[k]; }",
                super::NO_INPUT,
            ),
            ("xss", "res.send(render(req.query.q));", super::UNREAD),
        ] {
            assert_eq!(gap(rule, code), Some(why), "{code}");
        }
    }

    #[test]
    fn a_value_that_failed_its_test_is_proof() {
        for (rule, test, shown) in [
            ("open-redirect", "LIST.includes(v)", true),
            ("open-redirect", "LIST.hasOwnProperty(v)", true),
            ("open-redirect", "v.startsWith('/a/')", true),
            ("open-redirect", "BLOCKED.includes(v)", false),
            ("open-redirect", "isExternal(v)", false),
            ("open-redirect", "PATTERN.test(v)", false),
            ("path-traversal", "v.startsWith('/srv/files/')", true),
            ("path-traversal", "v.slice(0, ROOT.length) === ROOT", true),
            ("path-traversal", "v.startsWith('..')", false),
            ("path-traversal", "v === '..'", false),
            ("ssrf", "isAllowed(v)", true),
            ("ssrf", "isLocal(v)", false),
        ] {
            let sink = match rule {
                "open-redirect" => "res.redirect(v)",
                "ssrf" => "fetch(v)",
                _ => "fs.readFileSync(v)",
            };
            let source = format!(
                "function a(req, res) {{
  const v = req.query.v;
  if ({test}) {{
    {sink};
  }} else {{
    {sink};
  }}
}}
"
            );
            let checked = Some(super::CHECKED);
            assert_eq!(gap_in("a.js", rule, &source, 4), checked, "{test}");
            let refused = gap_in("a.js", rule, &source, 6);
            assert_eq!(refused, checked.filter(|_| !shown), "{test}");
        }
    }

    #[test]
    fn a_test_of_an_older_value_is_no_check() {
        let source = "function a(req, res) {
  let file = req.query.file;
  if (!isKnown(file)) return;
  file = req.query.other;
  fs.readFileSync(file);
  if (!isKnown(file)) return;
  file = file.trim();
  fs.readFileSync(file);
}
";
        let rule = "path-traversal";
        assert_eq!(gap_in("a.js", rule, source, 5), None);
        assert_eq!(gap_in("a.js", rule, source, 8), Some(super::CHECKED));
    }

    #[test]
    fn a_call_before_the_sink_counts_when_it_can_stop() {
        let source = "function show(text) {
  $('#a').html(text);
}
function check(text) {
  if (text.length > 9) throw new Error();
}
function a() {
  const text = location.hash.slice(1);
  show(text);
  document.write(text);
}
";
        assert_eq!(gap_in("a.js", "xss", source, 10), None);
        let stops = source.replace("  show(text)", "  check(text)");
        assert_eq!(gap_in("a.js", "xss", &stops, 10), Some(super::CHECKED));
        for (call, why) in [("db.any(sql)", None), ("check(sql)", Some(super::CHECKED))] {
            let code = format!("const sql = 'select ' + req.query.a;\n{call};\ndb.query(sql);");
            assert_eq!(gap("sql-injection", &code), why, "{call}");
        }
    }

    #[test]
    fn a_scheme_says_nothing_about_the_server() {
        for (test, why) in [
            ("to.protocol !== 'https:'", None),
            ("!['http:', 'https:'].includes(to.protocol)", None),
            ("to.hostname !== HOST", Some(super::CHECKED)),
        ] {
            let code =
                format!("const to = new URL(req.body.url);\nif ({test}) return;\nfetch(to.href);");
            assert_eq!(gap("ssrf", &code), why, "{test}");
        }
        // For a link the scheme is what matters.
        let code = "const to = req.query.to;\nif (!to.startsWith('http')) return;\nopen(to);";
        assert_eq!(gap("open-redirect", code), None);
        assert_eq!(gap("active-url", code), Some(super::CHECKED));
    }

    #[test]
    fn a_part_that_a_pattern_takes_out_is_input() {
        for (value, why) in [
            ("/next=([^&]*)/.exec(location.href)[1]", None),
            ("location.search.match(/next=(.+)/)[1]", None),
            ("new RegExp('next=(.*)').exec(location.href)[1]", None),
            (
                "location.href.substring(location.href.indexOf('?') + 1)",
                None,
            ),
            (
                "/next=([a-z]+)/.exec(location.href)[1]",
                Some(super::UNREAD),
            ),
            ("PATTERN.exec(location.href)[1]", Some(super::UNREAD)),
            ("location.href.substring(1)", Some(super::OWN_ADDRESS)),
        ] {
            let source = format!("window.location = {value};\n");
            assert_eq!(gap_in("a.js", "open-redirect", &source, 1), why, "{value}");
        }
        let source = "function a() {
  const found = location.href.match(/next=(.*)/);
  if (found) {
    window.location = found[1];
  }
  const [, next] = /next=(.*)/.exec(location.href);
  window.location = next;
}
";
        assert_eq!(gap_in("a.js", "open-redirect", source, 4), None);
        assert_eq!(gap_in("a.js", "open-redirect", source, 7), None);
        let strict = source.replace("(.*)", "([a-z]+)");
        assert!(gap_in("a.js", "open-redirect", &strict, 4).is_some());
        assert!(gap_in("a.js", "open-redirect", &strict, 7).is_some());
    }

    #[test]
    fn functions_of_a_library_are_known_by_its_import() {
        let source = "import files from 'node:path';
import other from './path';
const parser = require('qs');
app.get('/a', ({ query }, res) => {
  fs.readFileSync(files.normalize(query.name));
  fs.readFileSync(other.normalize(query.name));
  fs.readFileSync(files.basename(query.name));
});
app.get('/b', (req, res) => {
  fs.readFileSync(parser.parse(req.url).name);
});
";
        let rule = "path-traversal";
        assert_eq!(gap_in("a.js", rule, source, 5), None);
        assert_eq!(gap_in("a.js", rule, source, 6), Some(super::UNREAD));
        assert_eq!(gap_in("a.js", rule, source, 7), Some(super::UNREAD));
        assert_eq!(gap_in("a.js", rule, source, 10), None);
    }

    #[test]
    fn text_added_to_a_list_is_part_of_the_joined_text() {
        for (value, why) in [
            ("`a = ${req.query.a}`", None),
            ("'a = ?'", Some(super::NO_INPUT)),
        ] {
            let code = format!(
                "const parts = ['1'];\nparts.push({value});\ndb.query(parts.join(' and '));"
            );
            assert_eq!(gap("sql-injection", &code), why, "{value}");
        }
    }

    #[test]
    fn markup_from_another_page_is_input() {
        let source = "el.addEventListener('paste', (e) => {
  box.innerHTML = e.clipboardData.getData('text/html');
  box.innerHTML = clean(e.clipboardData.getData('text/html'));
  box.innerHTML = store.getData('text/html');
});
";
        assert_eq!(gap_in("a.js", "xss", source, 2), None);
        assert_eq!(gap_in("a.js", "xss", source, 3), Some(super::UNREAD));
        assert_eq!(gap_in("a.js", "xss", source, 4), Some(super::NO_INPUT));
    }

    #[test]
    fn a_name_inside_an_archive_is_input() {
        let source = "zip.getEntries().forEach((entry) => {
  fs.writeFileSync(path.join(dir, entry.entryName), entry.getData());
  const file = path.join(dir, entry.entryName);
  if (!file.startsWith(dir)) return;
  fs.writeFileSync(file, entry.getData());
});
";
        let rule = "path-traversal";
        assert_eq!(gap_in("a.js", rule, source, 2), None);
        assert_eq!(gap_in("a.js", rule, source, 5), Some(super::CHECKED));
    }

    #[test]
    fn what_a_component_gets_is_no_request() {
        let source = "export const Item = ({ input }) => (
  <a href={input.url}>{input.name}</a>
);
export default function Page({ searchParams }) {
  return <a href={searchParams.next}>Back</a>;
}
";
        assert_eq!(
            gap_in("a.tsx", "active-url", source, 2),
            Some(super::CALLER)
        );
        assert_eq!(gap_in("a.tsx", "active-url", source, 5), None);
        let hook = "import { useSearch } from '@tanstack/react-router';
function Back() {
  const search = useSearch({ from: ROUTE });
  return <a href={search.next}>Back</a>;
}
";
        assert_eq!(gap_in("a.tsx", "active-url", hook, 4), None);
        let own = hook.replace("@tanstack/react-router", "@/services/search");
        assert_eq!(
            gap_in("a.tsx", "active-url", &own, 4),
            Some(super::NO_INPUT)
        );
    }

    #[test]
    fn the_path_of_the_request_itself_is_no_choice_of_a_visitor() {
        let source = "export const loader = async ({ request }: LoaderFunctionArgs) => {
  const url = new URL(request.url);
  redirect(`${url.pathname.replace('/a', '/b')}${url.search}`, 301);
  redirect(url.searchParams.get('next'));
};
";
        let rule = "open-redirect";
        assert_eq!(gap_in("a.ts", rule, source, 3), Some(super::OWN_ADDRESS));
        assert_eq!(gap_in("a.ts", rule, source, 4), None);
    }

    #[test]
    fn functions_of_the_file_are_followed() {
        let source = "function go(res, to) {
  res.redirect(to);
}
function next(req) {
  return req.query.next;
}
function safe(to) {
  if (!isLocal(to)) return '/';
  return to;
}
app.get('/a', (req, res) => go(res, req.query.next));
app.get('/b', (req, res) => {
  res.redirect(next(req));
  res.redirect(safe(req.query.next));
});
";
        let rule = "open-redirect";
        assert_eq!(gap_in("a.js", rule, source, 2), None);
        assert_eq!(gap_in("a.js", rule, source, 13), None);
        assert_eq!(gap_in("a.js", rule, source, 14), Some(super::CHECKED));
        let alone = source.replace("go(res, req.query.next)", "other(res)");
        assert_eq!(gap_in("a.js", rule, &alone, 2), Some(super::CALLER));
    }

    #[test]
    fn an_address_set_in_a_try_block_can_be_the_old_one_in_its_catch() {
        let source = "async function open(req, res) {
  let url;
  try {
    url = new URL(req.query.page);
    url = new URL('login', BASE);
    res.redirect(url.href);
  } catch (e) {
    res.redirect(url.href);
  }
}
";
        assert_eq!(
            gap_in("a.js", "open-redirect", source, 6),
            Some(super::REPLACED)
        );
        assert_eq!(gap_in("a.js", "open-redirect", source, 8), None);
    }

    #[test]
    fn an_object_of_the_program_is_no_request() {
        let own = "function copy(request: RestoreJob) {
  fs.copyFileSync(request.path, target);
}
";
        let handler = own.replace("RestoreJob", "Request");
        assert!(gap_in("a.ts", "path-traversal", own, 2).is_some());
        assert_eq!(gap_in("a.ts", "path-traversal", &handler, 2), None);
    }

    #[test]
    fn markup_of_a_component_uses_names_of_its_script() {
        let source = "<script lang=\"ts\">
  let note = location.hash.slice(1);
  let title = settings.title;
</script>
{@html note}
{@html title}
";
        assert_eq!(gap_in("a.svelte", "xss", source, 5), None);
        assert_eq!(gap_in("a.svelte", "xss", source, 6), Some(super::NO_INPUT));
    }

    #[test]
    fn angular_input_fields_prove_external_input_while_plain_fields_stay_notes() {
        let source = r#"import { Component, Input, input } from "@angular/core";
import { DomSanitizer, SafeHtml } from "@angular/platform-browser";

@Component({ selector: "app-banner", template: "<div [innerHTML]='trusted'></div>" })
export class BannerComponent {
    @Input() rawBanner = "";
    signalBanner = input.required<string>();
    internalLabel = "hello";
    trusted: SafeHtml = "";
    constructor(private sanitizer: DomSanitizer) {}
    ngOnInit() {
        this.trusted = this.sanitizer.bypassSecurityTrustHtml(this.rawBanner);
        this.trusted = this.sanitizer.bypassSecurityTrustHtml(this.signalBanner());
        this.trusted = this.sanitizer.bypassSecurityTrustHtml(this.internalLabel);
    }
}
"#;
        assert_eq!(gap_in("banner.tsx", "xss", source, 12), None);
        assert_eq!(gap_in("banner.tsx", "xss", source, 13), None);
        assert_eq!(
            gap_in("banner.tsx", "xss", source, 14),
            Some(super::NO_INPUT)
        );
    }

    #[test]
    fn early_return_accept_guard_does_not_protect_fallthrough_sink() {
        let source = r#"app.get('/redir', (req, res) => {
  const next = String(req.query.next ?? '/');
  if (next.startsWith('/') && !next.startsWith('//')) {
    return res.redirect(next);
  }
  res.redirect(next);
});
"#;
        // Inside the safe `if` branch: checked (no open redirect).
        assert_eq!(
            gap_in("server.ts", "open-redirect", source, 4),
            Some(super::CHECKED)
        );
        // Fallthrough after early-return safe branch: check FAILED -> real open redirect!
        assert_eq!(gap_in("server.ts", "open-redirect", source, 6), None);
    }

    #[test]
    fn rules_without_data_flow_are_left_alone() {
        let source = "crypto.createHash('md5');\n";
        assert_eq!(gap_in("a.js", "weak-hash", source, 1), None);
        assert!(!ParsedFile::covers("redos"));
        assert!(ParsedFile::covers("path-traversal"));
    }
}
