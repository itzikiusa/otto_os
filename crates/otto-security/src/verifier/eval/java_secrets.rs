//! Java: passwords written in the source, and format strings that start with untrusted text.

use super::java_private::hides;
use super::java_rules::{enclosing_method, find_type, is_reassigned};
use super::*;
use crate::verifier::frameworks::literal_text;

/// How many calls and base classes are followed to find out what a helper method formats.
const MAX_HOPS: u8 = 4;
/// How many expressions are followed back to a network message.
const MAX_TRACE: usize = 300;
const TYPES: &[&str] = &[
    "class_declaration",
    "enum_declaration",
    "record_declaration",
    "interface_declaration",
];
/// Methods whose result still holds the text of the message they are called on.
const KEEPS_MESSAGE: &[&str] = &[
    "toString",
    "trim",
    "strip",
    "substring",
    "split",
    "concat",
    "toLowerCase",
    "toUpperCase",
    "toCharArray",
    "getBytes",
    "array",
    "content",
    "getMessage",
    "text",
    "copy",
    "duplicate",
    "retain",
    "slice",
    "readSlice",
    "readBytes",
    "readCharSequence",
];
/// Method names that pick a text by its key.
const LOOKUPS: &[&str] = &[
    "get",
    "find",
    "lookup",
    "load",
    "resolve",
    "translate",
    "message",
    "i18n",
];
/// Words in passwords that only stand for a real one.
const PLACEHOLDERS: &[&str] = &[
    "changeme",
    "replaceme",
    "your",
    "placeholder",
    "example",
    "dummy",
    "notfound",
    "fake",
    "test",
    "sample",
    "demo",
    "todo",
    "redacted",
    "protected",
];

pub(super) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk())
        .filter(|c| !c.kind().ends_with("comment"))
        .collect()
}

/// Every named node in `top`, itself included.
pub(super) fn below(top: Node<'_>) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut stack = vec![top];
    while let Some(cur) = stack.pop() {
        found.push(cur);
        stack.extend(cur.named_children(&mut cur.walk()));
    }
    found
}

/// Which argument of a call is a password. Constructors are called `new` here.
fn password_position(class: &str, method: &str, args: usize) -> Option<usize> {
    match (class, method, args) {
        ("KeyStore", "load" | "store" | "getKey", 2) | ("KeyManagerFactory", "init", 2) => Some(1),
        ("KeyStore", "setKeyEntry", 4) | ("DriverManager", "getConnection", 3) => Some(2),
        (_, "setPassword", 1) if class == "HikariConfig" || class.ends_with("DataSource") => {
            Some(0)
        }
        (_, "encode", 1) | (_, "matches", 2) if class.ends_with("PasswordEncoder") => Some(0),
        ("PBEKeySpec", "new", _) => Some(0),
        ("PasswordAuthentication" | "UsernamePasswordCredentials", "new", 2) => Some(1),
        _ => None,
    }
}

/// Empty, a template variable, one repeated character, or a word that asks to be replaced.
fn is_placeholder(password: &str) -> bool {
    let word: String = password
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '-' | '_' | '.' | ' '))
        .collect();
    let mut chars = word.chars();
    let first = chars.next();
    chars.all(|c| Some(c) == first)
        || ["${", "#{", "{{", "<", "%s"]
            .iter()
            .any(|open| password.starts_with(open))
        || PLACEHOLDERS.iter().any(|p| word.contains(p))
}

/// Tests and examples, told by what the file imports and by its package.
fn is_sample_code(source: &str) -> bool {
    const LIBRARIES: &[&str] = &["org.junit", "org.testng", "org.mockito", "org.assertj"];
    const PACKAGES: &[&str] = &[
        "test", "tests", "testing", "examples", "sample", "samples", "demo", "demos", "tutorial",
    ];
    let imports_tests = source.lines().any(|line| {
        line.trim_start()
            .strip_prefix("import ")
            .is_some_and(|name| LIBRARIES.iter().any(|l| name.contains(l)))
    });
    imports_tests
        || extract_java_package(source)
            .is_some_and(|package| package.split('.').any(|part| PACKAGES.contains(&part)))
}

/// `String.format`, `printf` and `MessageFormat.format`, by the text and class of the receiver.
fn formats_text(object: &str, class: &str, method: &str) -> bool {
    let is_message = object == "MessageFormat" || object.ends_with(".MessageFormat");
    if method == "format" && is_message {
        return true;
    }
    matches!(method, "format" | "printf")
        && (matches!(
            object,
            "String" | "java.lang.String" | "System.out" | "System.err"
        ) || object.ends_with(".getWriter()")
            || matches!(
                class,
                "PrintStream" | "PrintWriter" | "Formatter" | "Console"
            ))
}

/// The format string comes second when the first argument is a `Locale`.
fn format_position(first: &str) -> usize {
    let first = first.to_ascii_lowercase();
    let is_locale = !first.starts_with('"')
        && (first.starts_with("locale.")
            || first.starts_with("java.util.locale.")
            || first.ends_with("locale")
            || first.ends_with("locale()"));
    usize::from(is_locale)
}

/// The file handles network messages or requests.
fn receives_messages(source: &str) -> bool {
    ["netty.", "DatagramPacket", "Socket", "ServletRequest"]
        .iter()
        .any(|hint| source.contains(hint))
}

/// The argument all of them name.
fn agreed(mut found: impl Iterator<Item = Option<usize>>) -> Option<usize> {
    let first = found.next()??;
    found.all(|other| other == Some(first)).then_some(first)
}

pub(super) struct Param<'t> {
    pub(super) name: &'t str,
    pub(super) ty: &'t str,
    /// `Object... values`
    pub(super) rest: bool,
}

/// One source file, to look up what its classes declare.
#[derive(Clone, Copy)]
pub(super) struct JavaFile<'t> {
    pub(super) source: &'t str,
    pub(super) root: Node<'t>,
    pub(super) project: &'t ProjectIndex,
}

impl<'t> JavaFile<'t> {
    pub(super) fn text(&self, node: Node<'_>) -> &'t str {
        &self.source[node.byte_range()]
    }

    pub(super) fn part(&self, node: Node<'_>, field: &str) -> &'t str {
        node.child_by_field_name(field).map_or("", |n| self.text(n))
    }

    pub(super) fn params(&self, method: Node<'t>) -> Vec<Param<'t>> {
        let list = method.child_by_field_name("parameters");
        let mut found = Vec::new();
        for param in list.map_or_else(Vec::new, children) {
            match param.kind() {
                "formal_parameter" => found.push(Param {
                    name: self.part(param, "name"),
                    ty: self.part(param, "type"),
                    rest: false,
                }),
                "spread_parameter" => {
                    let parts = children(param);
                    found.push(Param {
                        name: parts.last().map_or("", |p| self.part(*p, "name")),
                        ty: "",
                        rest: true,
                    });
                }
                _ => {}
            }
        }
        found
    }

    /// Runs `look` on the class `name` of this file or of another one in the project.
    fn in_type<R>(
        &self,
        name: &str,
        look: impl for<'f> FnOnce(JavaFile<'f>, Node<'f>) -> R,
    ) -> Option<R> {
        if let Some(found) = find_type(self.root, self.source, name) {
            return Some(look(*self, found));
        }
        let parsed = self.project.load_class(name)?;
        if imports_conflict_with_class(self.source, name, None, &parsed.source) {
            return None;
        }
        let file = JavaFile {
            source: &parsed.source,
            root: parsed.tree.root_node(),
            project: self.project,
        };
        let found = find_type(file.root, file.source, name)?;
        Some(look(file, found))
    }

    /// The methods of `class` that `name` with this many arguments can mean.
    pub(super) fn methods(&self, class: Node<'t>, name: &str, args: usize) -> Vec<Node<'t>> {
        let body = class.child_by_field_name("body");
        let mut exact = Vec::new();
        let mut open = Vec::new();
        for member in body.map_or_else(Vec::new, children) {
            if member.kind() != "method_declaration" || self.part(member, "name") != name {
                continue;
            }
            let params = self.params(member);
            let fixed = params.iter().filter(|p| !p.rest).count();
            if fixed == params.len() && fixed == args {
                exact.push(member);
            } else if fixed < params.len() && fixed <= args {
                open.push(member);
            }
        }
        if exact.is_empty() {
            open
        } else {
            exact
        }
    }

    /// The declared type of a variable, parameter or field.
    pub(super) fn declared_type(&self, object: Node<'t>) -> Option<Node<'t>> {
        let name = self.text(object);
        let typed = |n: &Node<'t>| match n.kind() {
            "formal_parameter" | "resource" | "enhanced_for_statement"
                if self.part(*n, "name") == name =>
            {
                n.child_by_field_name("type")
            }
            "instanceof_expression" if self.part(*n, "name") == name => {
                n.child_by_field_name("right")
            }
            "variable_declarator" if self.part(*n, "name") == name => {
                n.parent()?.child_by_field_name("type")
            }
            _ => None,
        };
        // An anonymous class also sees the variables of the method around it.
        let mut method = enclosing_method(object);
        while let Some(m) = method {
            let local = below(m).iter().find_map(typed);
            if local.is_some() {
                return local;
            }
            method = enclosing_method(m);
        }
        let mut class = enclosing_class_body(object);
        while let Some(body) = class {
            let field = children(body)
                .into_iter()
                .filter(|f| f.kind() == "field_declaration")
                .flat_map(children)
                .find_map(|d| typed(&d));
            if field.is_some() {
                return field;
            }
            class = body.parent().and_then(enclosing_class_body);
        }
        None
    }

    /// The declared type of a name, or the class it stands for.
    fn class_of(&self, object: Node<'t>) -> Option<String> {
        if object.kind() != "identifier" {
            return None;
        }
        let name = self.text(object);
        match self.declared_type(object) {
            Some(ty) => Some(simple_type_name(self.text(ty))),
            None => name
                .starts_with(|c: char| c.is_ascii_uppercase())
                .then(|| name.to_owned()),
        }
    }

    /// The position of the `String` parameter that `node` passes on as it came in.
    fn own_text_parameter(&self, node: Node<'t>) -> Option<usize> {
        if node.kind() != "identifier" {
            return None;
        }
        let name = self.text(node);
        let method = enclosing_method(node)?;
        let at = self
            .params(method)
            .iter()
            .position(|p| p.name == name && p.ty == "String")?;
        let changes = below(method)
            .into_iter()
            .any(|n| n.kind() == "assignment_expression" && self.part(n, "left") == name);
        (!changes).then_some(at)
    }

    /// The format string of a call that formats text itself.
    fn direct_format(&self, call: Node<'t>, args: &[Node<'t>]) -> Option<Node<'t>> {
        let object = call.child_by_field_name("object")?;
        let method = self.part(call, "name");
        if method == "formatted" {
            return Some(object);
        }
        if !matches!(method, "format" | "printf") {
            return None;
        }
        let class = self.class_of(object).unwrap_or_default();
        if !formats_text(self.text(object), &class, method) {
            return None;
        }
        args.get(format_position(self.text(*args.first()?)))
            .copied()
    }

    /// Which argument of `call` a method of the project uses as a format string.
    fn helper_format_index(
        &self,
        call: Node<'t>,
        class: Option<&str>,
        args: usize,
        depth: u8,
        seen: &mut Vec<usize>,
    ) -> Option<usize> {
        let name = self.part(call, "name");
        let object = call.child_by_field_name("object");
        if object.is_some_and(|o| !matches!(self.text(o), "this" | "super")) {
            return self
                .in_type(class?, |file, found| {
                    file.format_index(found, name, args, depth, seen)
                })
                .flatten()
                .flatten();
        }
        // The class around the call first, then the ones around that.
        let mut cur = call;
        while let Some(parent) = cur.parent() {
            cur = parent;
            if !TYPES.contains(&cur.kind()) {
                continue;
            }
            if let Some(found) = self.format_index(cur, name, args, depth, seen) {
                return found;
            }
        }
        None
    }

    /// The same for the method `name` of `class` or of a class it extends. The outer `None`
    /// means that there is no such method.
    fn format_index(
        &self,
        class: Node<'t>,
        name: &str,
        args: usize,
        depth: u8,
        seen: &mut Vec<usize>,
    ) -> Option<Option<usize>> {
        if depth > MAX_HOPS {
            return None;
        }
        let own = self.methods(class, name, args);
        if own.is_empty() {
            let base = children(class.child_by_field_name("superclass")?);
            let base = simple_type_name(self.text(*base.first()?));
            return self
                .in_type(&base, |file, found| {
                    file.format_index(found, name, args, depth + 1, seen)
                })
                .flatten();
        }
        if own.iter().all(|m| m.child_by_field_name("body").is_none()) {
            // An interface: its few classes must all do the same.
            let known = self.project.implementations();
            let names = known
                .get(self.part(class, "name"))
                .filter(|names| names.len() <= 4);
            let found = names.into_iter().flatten().map(|class| {
                self.in_type(class, |file, found| {
                    file.format_index(found, name, args, depth + 1, seen)
                })
                .flatten()
                .flatten()
            });
            return Some(agreed(found));
        }
        // An overload that calls another one says nothing about itself.
        let own: Vec<Node<'t>> = own
            .into_iter()
            .filter(|m| !seen.contains(&m.id()))
            .collect();
        let found = own
            .into_iter()
            .map(|m| self.passed_as_format(m, args, depth, seen));
        Some(agreed(found))
    }

    /// The `String` parameter this method hands on as a format string.
    fn passed_as_format(
        &self,
        method: Node<'t>,
        args: usize,
        depth: u8,
        seen: &mut Vec<usize>,
    ) -> Option<usize> {
        let body = method.child_by_field_name("body")?;
        let params = self.params(method);
        let left_out = params.last().filter(|p| p.rest && args < params.len());
        // `values.length == 0 ? text : String.format(text, values)`
        let is_tested = left_out.is_some_and(|p| {
            let text = self.text(body);
            [
                ".length == ",
                ".length > ",
                ".length < ",
                " == null",
                " != null",
            ]
            .iter()
            .any(|test| text.contains(&format!("{}{test}", p.name)))
                || text.contains(&format!("mpty({}", p.name))
        });
        if is_tested {
            return None;
        }
        seen.push(method.id());
        let found = below(body)
            .into_iter()
            .find_map(|call| self.forwarded_format(call, method, depth, seen));
        seen.pop();
        found
    }

    fn forwarded_format(
        &self,
        call: Node<'t>,
        method: Node<'t>,
        depth: u8,
        seen: &mut Vec<usize>,
    ) -> Option<usize> {
        if call.kind() != "method_invocation" || enclosing_method(call) != Some(method) {
            return None;
        }
        let args = children(call.child_by_field_name("arguments")?);
        if let Some(format) = self.direct_format(call, &args) {
            return self.own_text_parameter(format);
        }
        if !args.iter().any(|a| self.own_text_parameter(*a).is_some()) {
            return None;
        }
        let class = call
            .child_by_field_name("object")
            .and_then(|o| self.class_of(o));
        let at = self.helper_format_index(call, class.as_deref(), args.len(), depth + 1, seen)?;
        self.own_text_parameter(*args.get(at)?)
    }

    /// The text of `expr` came in over the network or with a request, through variables, fields,
    /// maps, callers in the same file and getters. Only says yes when it can follow every step.
    fn is_message(&self, expr: Node<'t>, seen: &mut HashSet<usize>) -> bool {
        if seen.len() >= MAX_TRACE || !seen.insert(expr.id()) {
            return false;
        }
        let part = |field: &str| expr.child_by_field_name(field);
        let parts = match expr.kind() {
            "identifier" => return self.variable_is_message(expr, seen),
            "method_invocation" => return self.call_is_message(expr, seen),
            "field_access" => {
                return self.part(expr, "object") == "this"
                    && self.field_is_message(expr, self.part(expr, "field"), seen);
            }
            "parenthesized_expression" => [children(expr).first().copied(), None],
            "cast_expression" => [part("value"), None],
            "array_access" => [part("array"), None],
            "ternary_expression" => [part("consequence"), part("alternative")],
            "binary_expression" if self.part(expr, "operator") == "+" => {
                [part("left"), part("right")]
            }
            "object_creation_expression" if self.part(expr, "type") == "String" => {
                let args = part("arguments").map_or_else(Vec::new, children);
                [args.first().copied(), None]
            }
            _ => return false,
        };
        parts
            .into_iter()
            .flatten()
            .any(|p| self.is_message(p, seen))
    }

    fn variable_is_message(&self, var: Node<'t>, seen: &mut HashSet<usize>) -> bool {
        let name = self.text(var);
        let Some(method) = enclosing_method(var) else {
            return self.field_is_message(var, name, seen);
        };
        let mut declared = false;
        let mut values = Vec::new();
        for n in below(method) {
            let is_named = |field: &str| self.part(n, field) == name;
            match n.kind() {
                "variable_declarator" | "resource" | "enhanced_for_statement"
                    if is_named("name") =>
                {
                    declared = true;
                    values.extend(n.child_by_field_name("value"));
                }
                "instanceof_expression" if is_named("name") => {
                    declared = true;
                    values.extend(n.child_by_field_name("left"));
                }
                "assignment_expression" if is_named("left") => {
                    values.extend(n.child_by_field_name("right"));
                }
                // A lambda or a catch clause has its own variable with this name.
                "lambda_expression" if is_named("parameters") => return false,
                "catch_formal_parameter" if is_named("name") => return false,
                "inferred_parameters" if children(n).iter().any(|p| self.text(*p) == name) => {
                    return false;
                }
                "formal_parameter"
                    if is_named("name") && n.parent().and_then(|l| l.parent()) != Some(method) =>
                {
                    return false;
                }
                _ => {}
            }
        }
        let at = self.params(method).iter().position(|p| p.name == name);
        if !declared && at.is_none() {
            return self.field_is_message(var, name, seen);
        }
        if self.is_checked(method, name, &values) {
            return false;
        }
        at.is_some_and(|at| {
            self.is_message_parameter(method, at) || self.callers_pass_message(method, at, seen)
        }) || values.into_iter().any(|v| self.is_message(v, seen))
    }

    /// The code looks at the text or its percent signs, so it may refuse or double them.
    fn is_checked(&self, method: Node<'t>, name: &str, values: &[Node<'t>]) -> bool {
        let text = self.text(method);
        [".matches(", ".contains(\"%", ".indexOf('%", ".indexOf(\"%"]
            .iter()
            .any(|check| text.contains(&format!("{name}{check}")))
            || text.contains(&format!("matcher({name})"))
            || text.contains(&format!(".contains({name})"))
            || values.iter().any(|v| {
                let value = self.text(*v);
                value.contains(".replace") && value.contains("\"%")
            })
    }

    /// `channelRead(ctx, msg)` and `decode(…)` of a Netty handler.
    fn is_message_parameter(&self, method: Node<'t>, at: usize) -> bool {
        let params = self.params(method);
        let is_handler = matches!(
            self.part(method, "name"),
            "channelRead" | "channelRead0" | "messageReceived" | "decode"
        ) && self.source.contains("netty.")
            && params
                .first()
                .is_some_and(|p| matches!(p.ty, "ChannelHandlerContext" | "Channel"));
        is_handler
            && params.get(at).is_some_and(|p| {
                !matches!(
                    simple_type_name(p.ty).as_str(),
                    "ChannelHandlerContext"
                        | "Channel"
                        | "SocketAddress"
                        | "InetSocketAddress"
                        | "List"
                )
            })
    }

    fn callers_pass_message(&self, method: Node<'t>, at: usize, seen: &mut HashSet<usize>) -> bool {
        let name = self.part(method, "name");
        let count = self.params(method).len();
        let Some(class) = enclosing_class_body(method) else {
            return false;
        };
        below(class)
            .into_iter()
            .filter(|c| c.kind() == "method_invocation" && self.part(*c, "name") == name)
            .filter(|c| matches!(self.part(*c, "object"), "" | "this"))
            .filter_map(|c| c.child_by_field_name("arguments"))
            .map(children)
            .filter(|args| args.len() == count)
            .any(|args| self.is_message(args[at], seen))
    }

    /// A method of the class around `from` stores a message in the field `name`.
    fn field_is_message(&self, from: Node<'t>, name: &str, seen: &mut HashSet<usize>) -> bool {
        let mut class = enclosing_class_body(from);
        while let Some(body) = class {
            let declared = children(body)
                .into_iter()
                .filter(|f| f.kind() == "field_declaration")
                .flat_map(children)
                .find(|d| d.kind() == "variable_declarator" && self.part(*d, "name") == name);
            let Some(field) = declared else {
                class = body.parent().and_then(enclosing_class_body);
                continue;
            };
            let full = format!("this.{name}");
            let mut values: Vec<Node<'t>> = below(body)
                .into_iter()
                .filter(|n| n.kind() == "assignment_expression")
                .filter(|n| {
                    let left = self.part(*n, "left");
                    left == full
                        || (left == name
                            && !enclosing_method(*n).is_some_and(|m| hides(m, self.source, name)))
                })
                .filter_map(|n| n.child_by_field_name("right"))
                .collect();
            values.extend(field.child_by_field_name("value"));
            return values.into_iter().any(|v| self.is_message(v, seen));
        }
        false
    }

    fn call_is_message(&self, call: Node<'t>, seen: &mut HashSet<usize>) -> bool {
        let name = self.part(call, "name");
        let args = call
            .child_by_field_name("arguments")
            .map_or_else(Vec::new, children);
        let object = call
            .child_by_field_name("object")
            .filter(|o| self.text(*o) != "this");
        let Some(object) = object else {
            let class = enclosing_class_body(call).and_then(|body| body.parent());
            return class.is_some_and(|c| self.returns_message(c, name, args.len(), seen));
        };
        let owner = self.text(object);
        if matches!(
            (owner, name),
            ("String", "valueOf") | ("Objects", "toString" | "requireNonNull")
        ) {
            return args.first().is_some_and(|a| self.is_message(*a, seen));
        }
        if KEEPS_MESSAGE.contains(&name)
            && (self.is_message(object, seen)
                || (name == "concat" && args.first().is_some_and(|a| self.is_message(*a, seen))))
        {
            return true;
        }
        if matches!(
            name,
            "get" | "getOrDefault" | "remove" | "poll" | "peek" | "take"
        ) && self.holds_message(object, seen)
        {
            return true;
        }
        let Some(class) = self.class_of(object) else {
            return false;
        };
        match (class.as_str(), name) {
            ("DatagramPacket", "getData") => self.source.contains(".receive("),
            (
                "HttpServletRequest" | "ServletRequest",
                "getParameter" | "getHeader" | "getQueryString",
            ) => true,
            _ => self
                .in_type(&class, |file, found| {
                    file.returns_message(found, name, args.len(), seen)
                })
                .unwrap_or(false),
        }
    }

    /// Something in the method or class puts a message into this map, list or queue.
    fn holds_message(&self, object: Node<'t>, seen: &mut HashSet<usize>) -> bool {
        let bare = |text: &'t str| text.strip_prefix("this.").unwrap_or(text);
        let name = bare(self.text(object));
        let scope = enclosing_method(object)
            .filter(|m| hides(*m, self.source, name))
            .or_else(|| enclosing_class_body(object));
        let Some(scope) = scope else {
            return false;
        };
        below(scope)
            .into_iter()
            .filter(|c| c.kind() == "method_invocation" && bare(self.part(*c, "object")) == name)
            .filter(|c| {
                matches!(
                    self.part(*c, "name"),
                    "put" | "putIfAbsent" | "add" | "addLast" | "offer" | "push" | "set"
                )
            })
            .filter_map(|c| children(c.child_by_field_name("arguments")?).pop())
            .any(|stored| self.is_message(stored, seen))
    }

    /// The one method `name` of `class` gives back a message.
    fn returns_message(
        &self,
        class: Node<'t>,
        name: &str,
        args: usize,
        seen: &mut HashSet<usize>,
    ) -> bool {
        let methods = self.methods(class, name, args);
        let [method] = methods[..] else {
            return false;
        };
        below(method)
            .into_iter()
            .filter(|r| r.kind() == "return_statement" && enclosing_method(*r) == Some(method))
            .filter_map(|r| children(r).first().copied())
            .any(|value| self.is_message(value, seen))
    }
}

impl<'a> MethodEvaluator<'a> {
    pub(super) fn java_file(&self) -> JavaFile<'a> {
        JavaFile {
            source: self.source,
            root: self.file_tree.root_node(),
            project: self.project,
        }
    }

    /// `return switch (kind) { case 1 -> run(x); … }`: looks for sinks in the arms. What the
    /// switch gives back is not known.
    pub(super) fn run_switch_value(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        self.analysis.incomplete = true;
        if self.reports {
            self.exec_switch(node, env);
        }
        AbstractValue::Unknown
    }

    /// `yield value;` ends its arm of the switch.
    pub(super) fn run_yield(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        self.analysis.incomplete = true;
        self.mark_line(node);
        if let Some(value) = node.named_child(0) {
            self.eval_expr(value, env);
        }
        FlowAction::Break
    }

    /// `String.format(untrusted, …)`, `untrusted.formatted(…)`, and calls that hand untrusted
    /// text to a method of the project that formats it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_format_call(
        &mut self,
        line: u64,
        class: &str,
        method: &str,
        recv_val: &AbstractValue,
        object: Option<Node<'a>>,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
    ) {
        // A comment between the arguments shifts them.
        if nodes.len() != args.len() {
            return;
        }
        let owner = object.map_or("", |o| self.text(o));
        let found = if method == "formatted" {
            object.map(|o| (o, recv_val.clone()))
        } else if formats_text(owner, class, method) {
            let at = format_position(nodes.first().map_or("", |n| self.text(*n)));
            nodes.get(at).copied().zip(args.get(at).cloned())
        } else {
            self.helper_format(class, nodes, args)
        };
        let Some((format, value)) = found else {
            return;
        };
        if value.is_always_safe() {
            return;
        }
        // Escaping for HTML or SQL leaves the percent signs alone.
        let untrusted =
            value.is_tainted_for(CWE_MASK_CODE) && !is_guess(&value) && !self.is_picked(format);
        let file = self.java_file();
        // Network messages are not input for the evaluator, so it knows nothing about them.
        let may_be_message =
            matches!(value, AbstractValue::Unknown) && receives_messages(self.source);
        let is_reported = match file.own_text_parameter(format) {
            // The callers are reported where they pass the text.
            Some(at) => {
                self.depth == 0
                    && (untrusted
                        || (may_be_message
                            && enclosing_method(format)
                                .is_some_and(|m| file.is_message_parameter(m, at))))
            }
            None => untrusted || (may_be_message && file.is_message(format, &mut HashSet::new())),
        };
        if is_reported {
            self.report(
                line,
                "CWE-134",
                "otto.verifier.java.format-string",
                "Untrusted text is used as a format string. Pass it as an argument instead.",
            );
        }
    }

    /// The argument that a method of the project uses as a format string.
    fn helper_format(
        &self,
        class: &str,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
    ) -> Option<(Node<'a>, AbstractValue)> {
        let is_open = |v: &AbstractValue| {
            v.is_any_tainted()
                || (matches!(v, AbstractValue::Unknown) && receives_messages(self.source))
        };
        if !args.iter().any(is_open) {
            return None;
        }
        let call = nodes.first()?.parent()?.parent()?;
        let class = Some(class).filter(|c| !c.is_empty());
        let at =
            self.java_file()
                .helper_format_index(call, class, args.len(), 0, &mut Vec::new())?;
        Some((*nodes.get(at)?, args.get(at)?.clone()))
    }

    /// `Messages.get(key)` of a class nobody could read: the input only picks one of the
    /// program's own texts.
    fn is_picked(&self, format: Node<'a>) -> bool {
        let call = self.given_value(format);
        if call.kind() != "method_invocation" {
            return false;
        }
        let file = self.java_file();
        let name = file.part(call, "name");
        let args = call
            .child_by_field_name("arguments")
            .map_or(0, |list| children(list).len());
        let is_read = match call.child_by_field_name("object") {
            None => enclosing_class_body(call)
                .and_then(|body| body.parent())
                .is_some_and(|class| !file.methods(class, name, args).is_empty()),
            Some(o) if o.kind() == "identifier" => {
                let owner = self.text(o);
                !owner.starts_with(|c: char| c.is_ascii_uppercase())
                    || file
                        .in_type(owner, |file, class| {
                            !file.methods(class, name, args).is_empty()
                        })
                        .unwrap_or(false)
            }
            Some(_) => true,
        };
        !is_read && args > 0 && LOOKUPS.iter().any(|l| name.starts_with(l))
    }

    pub(super) fn check_password_constructor(
        &mut self,
        line: u64,
        class: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) {
        let nodes = arg_list.map_or_else(Vec::new, children);
        self.check_password(line, class, "new", None, &nodes, args);
    }

    /// A password written in the source is known to everyone who can read the code.
    pub(super) fn check_password(
        &mut self,
        line: u64,
        class: &str,
        method: &str,
        object: Option<Node<'a>>,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
    ) {
        if self.depth > 0 || nodes.len() != args.len() {
            return;
        }
        // `var store = KeyStore.getInstance("PKCS12")`
        let class = object
            .filter(|_| matches!(class, "" | "var"))
            .and_then(|o| self.given_value(o).child_by_field_name("object"))
            .map_or(class, |maker| self.text(maker));
        let is_account = nodes.len() == 1 && self.creates_account(method, object);
        let Some(at) = password_position(class, method, nodes.len()).or(is_account.then_some(0))
        else {
            return;
        };
        let (Some(node), Some(value)) = (nodes.get(at), args.get(at)) else {
            return;
        };
        let line = if is_account {
            self.line_of(*node)
        } else {
            line
        };
        let Some(password) = self.written_password(*node, value) else {
            return;
        };
        if is_placeholder(&password)
            || is_sample_code(self.source)
            || self.is_harmless_password(method, object, nodes, args, &password)
        {
            return;
        }
        self.report(
            line,
            "CWE-798",
            "otto.verifier.java.hardcoded-password",
            "The password is written in the source. Load it from a secret store.",
        );
    }

    /// Passwords that protect nothing: of a store that only lives in memory or holds public
    /// certificates, of a database in memory, or hashed by a command-line helper.
    fn is_harmless_password(
        &self,
        method: &str,
        object: Option<Node<'a>>,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
        password: &str,
    ) -> bool {
        let source = self.source;
        match method {
            "load" => {
                let store = object.map_or(String::new(), |o| self.text(o).to_ascii_lowercase());
                nodes[0].kind() == "null_literal"
                    || store.contains("trust")
                    || (password == "changeit" && source.contains("cacerts"))
            }
            "setKeyEntry" | "getKey" | "init" => {
                source.contains(".load(null") && !source.contains(".store(")
            }
            "getConnection" => {
                matches!(&args[0], AbstractValue::ConstStr(url) if url.contains(":mem"))
            }
            // Spring names the hash in front: `{noop}` is none, and other text is no password.
            "password" => match password.strip_prefix('{').and_then(|p| p.split_once('}')) {
                Some((hash, plain)) => hash != "noop" || plain.is_empty() || is_placeholder(plain),
                None => false,
            },
            "encode" => enclosing_method(nodes[0])
                .and_then(|m| m.child_by_field_name("name"))
                .is_some_and(|n| self.text(n) == "main"),
            _ => false,
        }
    }

    /// The text of a password given as a literal, a variable set to one, or a constant.
    fn written_password(&self, node: Node<'a>, value: &AbstractValue) -> Option<String> {
        let node = self.before_to_chars(node);
        if node.kind() == "field_access" {
            let owner = self.text(node.child_by_field_name("object")?);
            let field = self.text(node.child_by_field_name("field")?);
            if owner == "this" {
                return self.constant_password(node, field);
            }
            return match self.static_member_value(owner, field)? {
                AbstractValue::ConstStr(text) => Some(text),
                _ => None,
            };
        }
        if node.kind() != "identifier" {
            return self.literal_password(node);
        }
        let name = self.text(node);
        let method = enclosing_method(node)?;
        if !hides(method, self.source, name) {
            return self.constant_password(node, name);
        }
        let file = self.java_file();
        let is_given = file.params(method).iter().any(|p| p.name == name);
        let is_known = matches!(value, AbstractValue::ConstStr(_));
        if is_given || (!is_known && is_reassigned(self.source, name)) {
            return None;
        }
        let given = self.given_value(node);
        if given == node {
            return None;
        }
        self.written_password(given, value)
    }

    /// `text` in `text.toCharArray()`.
    fn before_to_chars(&self, node: Node<'a>) -> Node<'a> {
        let is_call = node.kind() == "method_invocation"
            && node.child_by_field_name("name").map(|n| self.text(n)) == Some("toCharArray");
        node.child_by_field_name("object")
            .filter(|_| is_call)
            .unwrap_or(node)
    }

    fn literal_password(&self, node: Node<'a>) -> Option<String> {
        let text = self.before_to_chars(node);
        if text.kind() != "string_literal" {
            return None;
        }
        literal_text(self.text(text))
    }

    /// The literal a `final` field of the classes around `from` is set to.
    fn constant_password(&self, from: Node<'a>, name: &str) -> Option<String> {
        let mut class = enclosing_class_body(from);
        while let Some(body) = class {
            for field in children(body) {
                if field.kind() != "field_declaration" {
                    continue;
                }
                let declared = children(field)
                    .into_iter()
                    .find(|d| d.child_by_field_name("name").map(|n| self.text(n)) == Some(name));
                if let Some(declared) = declared {
                    if !has_modifier_token(field, self.source, &["final"]) {
                        return None;
                    }
                    return self.literal_password(declared.child_by_field_name("value")?);
                }
            }
            class = body.parent().and_then(enclosing_class_body);
        }
        None
    }
}
