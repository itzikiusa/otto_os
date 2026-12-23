//! Java: whether an unescaped Wicket label can show text that somebody typed.
//!
//! `setEscapeModelStrings(false)` is normal for `&nbsp;`, translations and numbers. The content of
//! the label is followed back through variables, fields and methods of the project.

use super::java_private::hides;
use super::java_rules::{enclosing_method, find_type};
use super::java_secrets::{below, children, JavaFile};
use super::*;

/// How many expressions are followed for one label.
const MAX_STEPS: usize = 600;
/// How many calls deep a text is followed.
const MAX_HOPS: usize = 5;
const MAX_BASES: usize = 4;
/// How long a chain like `a.b().c.d()` may be.
const MAX_CHAIN: usize = 12;

/// Values a person or another program sent.
const RECEIVED: &[&str] = &[
    "HttpServletRequest",
    "IRequestParameters",
    "PageParameters",
    "ResultSet",
    "StringValue",
    "WebRequest",
];
const FILE_READERS: &[&str] = &[
    "BufferedReader",
    "FileInputStream",
    "FileReader",
    "InputStreamReader",
];
/// Types whose text has no free part.
const PLAIN_TYPES: &[&str] = &[
    "AtomicInteger",
    "AtomicLong",
    "BigDecimal",
    "BigInteger",
    "Calendar",
    "Character",
    "Class",
    "Date",
    "Duration",
    "Instant",
    "LocalDate",
    "LocalDateTime",
    "Number",
    "UUID",
    "char",
];
/// Calls that put their arguments into the object they are called on.
const FILLS: &[&str] = &[
    "add",
    "addAll",
    "append",
    "insert",
    "push",
    "put",
    "setObject",
];
/// Calls that give back the text of the object they are called on.
const KEEPS_TEXT: &[&str] = &[
    "append",
    "concat",
    "formatted",
    "get",
    "getObject",
    "insert",
    "next",
    "repeat",
    "replace",
    "replaceAll",
    "replaceFirst",
    "split",
    "strip",
    "substring",
    "toLowerCase",
    "toString",
    "toUpperCase",
    "trim",
];
const COUNTS: &[&str] = &[
    "compareTo",
    "count",
    "equals",
    "getTime",
    "hashCode",
    "indexOf",
    "length",
    "ordinal",
    "size",
];
const TRANSLATIONS: &[&str] = &[
    "getLocalizedString",
    "getMessage",
    "getString",
    "message",
    "translate",
];

/// What a text can hold. The later one wins when two are joined.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Text {
    /// Written in the program, a number, a translation, or escaped.
    Fixed,
    Unknown,
    /// Read from a request, a file or an object of the application.
    Free,
}

struct Trace {
    steps: usize,
    /// Expressions being followed, to stop at `text = text + "x"`.
    open: Vec<usize>,
}

/// A type name and the other project file it was read in.
struct Typed {
    file: Option<Arc<ParsedJavaFile>>,
    name: String,
}

struct Reader<'t> {
    file: JavaFile<'t>,
    /// The method being followed and what its caller gave it.
    given: Option<(usize, HashMap<String, Text>)>,
    /// Entered through another object, which keeps values nobody here can see.
    outside: bool,
    hops: usize,
}

fn escapes(method: &str, object: &str) -> bool {
    let method = method.to_ascii_lowercase();
    (method.contains("escape") && !method.contains("unescape"))
        || method.contains("sanitize")
        || method.starts_with("encode")
        || (method == "clean" && object.ends_with("Jsoup"))
}

/// `isEmpty()`, `hasNext()`, `intValue()`, `size()`.
fn gives_a_number(method: &str) -> bool {
    let asks = ["is", "has"].iter().any(|start| {
        method
            .strip_prefix(start)
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
    });
    asks || COUNTS.contains(&method) || method.ends_with("Value")
}

/// `String.format(…)`, `Model.of(…)`: static calls that only hand their arguments on.
fn joins_arguments(class: &str, method: &str) -> bool {
    matches!(
        (class, method),
        ("String", "format" | "join" | "valueOf")
            | ("MessageFormat", "format")
            | (
                "Objects",
                "toString" | "requireNonNull" | "requireNonNullElse"
            )
            | ("Model" | "Optional" | "List", "of" | "ofNullable")
            | ("Arrays", "asList")
    )
}

/// The type and the declaration of the field `name`.
fn field_in<'f>(file: JavaFile<'f>, body: Node<'f>, name: &str) -> Option<(Node<'f>, Node<'f>)> {
    children(body)
        .into_iter()
        .filter(|f| f.kind() == "field_declaration")
        .find_map(|field| {
            let declared = children(field)
                .into_iter()
                .find(|d| d.kind() == "variable_declarator" && file.part(*d, "name") == name)?;
            Some((field, declared))
        })
}

fn is_class_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_uppercase())
}

impl<'t> Reader<'t> {
    fn open<'p>(&self, file: &'p Option<Arc<ParsedJavaFile>>) -> JavaFile<'p>
    where
        't: 'p,
    {
        match file {
            Some(parsed) => JavaFile {
                source: &parsed.source,
                root: parsed.tree.root_node(),
                project: self.file.project,
            },
            None => self.file,
        }
    }

    fn here(&self, node: Node<'t>) -> Typed {
        Typed {
            file: None,
            name: self.file.text(node).to_owned(),
        }
    }

    /// The class a type name stands for, in the file that uses it or in another one.
    fn find_class(&self, used: &Typed) -> Option<Typed> {
        let name = simple_type_name(&used.name);
        let file = self.open(&used.file);
        if find_type(file.root, file.source, &name).is_some() {
            return Some(Typed {
                file: used.file.clone(),
                name,
            });
        }
        let class_in = |outer: &str| {
            file.project
                .load_class(outer)
                .filter(|p| find_type(p.tree.root_node(), &p.source, &name).is_some())
        };
        let found = class_in(&name)
            .filter(|p| !imports_conflict_with_class(file.source, &name, None, &p.source))
            .or_else(|| {
                // `import a.Outer.Inner;` and `Outer.Inner x`
                let end = format!(".{name};");
                let path = file
                    .source
                    .lines()
                    .filter_map(|l| l.trim().strip_prefix("import "))
                    .find(|l| l.ends_with(&end))
                    .unwrap_or(&used.name);
                let path = path.split(['<', ';']).next()?;
                class_in(path.rsplit('.').nth(1)?.trim())
            })?;
        Some(Typed {
            file: Some(found),
            name,
        })
    }

    /// Runs `look` on a class and the ones it extends until it finds something.
    fn member<R>(
        &self,
        mut owner: Typed,
        mut look: impl for<'f> FnMut(JavaFile<'f>, Node<'f>) -> Option<R>,
    ) -> Option<(Option<Arc<ParsedJavaFile>>, R)> {
        for _ in 0..MAX_BASES {
            let class = self.find_class(&owner)?;
            let file = self.open(&class.file);
            let node = find_type(file.root, file.source, &class.name)?;
            if let Some(found) = look(file, node) {
                return Some((class.file.clone(), found));
            }
            let base = children(node.child_by_field_name("superclass")?);
            let name = file.text(*base.first()?).to_owned();
            owner = Typed {
                file: class.file.clone(),
                name,
            };
        }
        None
    }

    /// The classes around `node`, the nearest first.
    fn own_classes(&self, node: Node<'t>) -> Vec<Typed> {
        let mut found = Vec::new();
        let mut around = enclosing_class_body(node).and_then(|body| body.parent());
        while let Some(class) = around {
            found.extend(class.child_by_field_name("name").map(|n| self.here(n)));
            around = enclosing_class_body(class).and_then(|body| body.parent());
        }
        found
    }

    /// The type of the field `name`, and whether it is static.
    fn field_type(&self, owner: Typed, name: &str) -> Option<(Typed, bool)> {
        let (file, (name, is_static)) = self.member(owner, |file, class| {
            let (field, _) = field_in(file, class.child_by_field_name("body")?, name)?;
            let is_static = has_modifier_token(field, file.source, &["static"]);
            Some((file.part(field, "type").to_owned(), is_static))
        })?;
        Some((Typed { file, name }, is_static))
    }

    fn type_of(&self, expr: Node<'t>, chain: usize) -> Option<Typed> {
        if chain > MAX_CHAIN {
            return None;
        }
        let field_of_own = |name: &str| {
            self.own_classes(expr)
                .into_iter()
                .find_map(|class| self.field_type(class, name))
                .map(|(ty, _)| ty)
        };
        match expr.kind() {
            "parenthesized_expression" => self.type_of(*children(expr).first()?, chain + 1),
            "cast_expression" | "object_creation_expression" => {
                Some(self.here(expr.child_by_field_name("type")?))
            }
            "this" => self.own_classes(expr).into_iter().next(),
            "identifier" => match self.file.declared_type(expr) {
                Some(ty) => Some(self.here(ty)).filter(|t| t.name != "var"),
                None if is_class_name(self.file.text(expr)) => Some(self.here(expr)),
                None => field_of_own(self.file.text(expr)),
            },
            "field_access" => {
                let object = expr.child_by_field_name("object")?;
                let field = self.file.part(expr, "field");
                if self.file.text(object) == "this" {
                    return field_of_own(field);
                }
                let owner = self.type_of(object, chain + 1)?;
                self.field_type(owner, field).map(|(ty, _)| ty)
            }
            "method_invocation" => {
                let name = self.file.part(expr, "name");
                let count = children(expr.child_by_field_name("arguments")?).len();
                let result = |owner: Typed| {
                    self.member(owner, |file, class| {
                        let found = file.methods(class, name, count);
                        Some(file.part(*found.first()?, "type").to_owned())
                    })
                };
                let object = expr
                    .child_by_field_name("object")
                    .filter(|o| !matches!(self.file.text(*o), "this" | "super"));
                let (file, name) = match object {
                    Some(object) => result(self.type_of(object, chain + 1)?)?,
                    None => self.own_classes(expr).into_iter().find_map(result)?,
                };
                Some(Typed { file, name })
            }
            _ => None,
        }
    }

    /// What a value of this type can hold when nothing else is known about it.
    fn text_of_type(&self, ty: &Typed) -> Text {
        let name = simple_type_name(&ty.name);
        if is_numeric_type(&name) || PLAIN_TYPES.contains(&name.as_str()) {
            return Text::Fixed;
        }
        if ty.name.contains("String") || ty.name.contains("CharSequence") {
            return Text::Free;
        }
        let is_enum = self.find_class(ty).is_some_and(|class| {
            let file = self.open(&class.file);
            find_type(file.root, file.source, &class.name)
                .is_some_and(|found| found.kind() == "enum_declaration")
        });
        if is_enum {
            Text::Fixed
        } else {
            Text::Unknown
        }
    }

    fn joined(&self, parts: Vec<Node<'t>>, trace: &mut Trace) -> Text {
        parts
            .into_iter()
            .map(|p| self.text(p, trace))
            .max()
            .unwrap_or(Text::Unknown)
    }

    fn text(&self, expr: Node<'t>, trace: &mut Trace) -> Text {
        if trace.steps == 0 {
            return Text::Unknown;
        }
        trace.steps -= 1;
        if trace.open.contains(&expr.id()) {
            return Text::Fixed;
        }
        trace.open.push(expr.id());
        let found = self.text_inside(expr, trace);
        trace.open.pop();
        found
    }

    fn text_inside(&self, expr: Node<'t>, trace: &mut Trace) -> Text {
        let part = |field: &str| expr.child_by_field_name(field);
        let parts = match expr.kind() {
            "identifier" => return self.variable(expr, trace),
            "field_access" => return self.field(expr, trace),
            "method_invocation" => return self.call(expr, trace),
            "object_creation_expression" => return self.created(expr, trace),
            "lambda_expression" => match part("body") {
                Some(body) if body.kind() == "block" => {
                    self.returns_in(body, enclosing_method(expr))
                }
                body => body.into_iter().collect(),
            },
            "cast_expression" if is_numeric_type(self.file.part(expr, "type")) => {
                return Text::Fixed;
            }
            "cast_expression" => part("value").into_iter().collect(),
            "parenthesized_expression" | "array_initializer" => children(expr),
            "array_access" => part("array").into_iter().collect(),
            "assignment_expression" => part("right").into_iter().collect(),
            "ternary_expression" => {
                let both = [part("consequence"), part("alternative")];
                both.into_iter().flatten().collect()
            }
            "binary_expression" if self.file.part(expr, "operator") == "+" => {
                let both = [part("left"), part("right")];
                both.into_iter().flatten().collect()
            }
            "array_creation_expression" => match part("value") {
                Some(items) => children(items),
                None => return Text::Fixed,
            },
            "binary_expression"
            | "unary_expression"
            | "update_expression"
            | "instanceof_expression"
            | "text_block"
            | "true"
            | "false" => return Text::Fixed,
            kind if kind.ends_with("literal") => return Text::Fixed,
            _ => return Text::Unknown,
        };
        self.joined(parts, trace)
    }

    /// Whether `scope` declares the variable `name`, and everything it is given there.
    fn values_in(&self, scope: Node<'t>, name: &str) -> (bool, Vec<Node<'t>>) {
        let mut declared = false;
        let mut values = Vec::new();
        for n in below(scope) {
            let part = |field: &str| self.file.part(n, field);
            match n.kind() {
                "variable_declarator" | "resource" | "enhanced_for_statement"
                    if part("name") == name =>
                {
                    declared = true;
                    values.extend(n.child_by_field_name("value"));
                }
                "assignment_expression" if part("left") == name => {
                    values.extend(n.child_by_field_name("right"));
                }
                "method_invocation"
                    if FILLS.contains(&part("name")) && self.root_name(n) == Some(name) =>
                {
                    let args = n.child_by_field_name("arguments");
                    values.extend(args.map_or_else(Vec::new, children));
                }
                _ => {}
            }
        }
        (declared, values)
    }

    /// `sb` in `sb.append(a).append(b)`.
    fn root_name(&self, call: Node<'t>) -> Option<&'t str> {
        let mut cur = call;
        while cur.kind() == "method_invocation" {
            cur = cur.child_by_field_name("object")?;
        }
        (cur.kind() == "identifier").then(|| self.file.text(cur))
    }

    /// The method that declares the variable `name`, and what it is given there.
    fn local(&self, from: Node<'t>, name: &str) -> Option<(Node<'t>, Vec<Node<'t>>)> {
        let mut method = enclosing_method(from);
        while let Some(m) = method {
            let (declared, values) = self.values_in(m, name);
            if declared || self.file.params(m).iter().any(|p| p.name == name) {
                return Some((m, values));
            }
            method = enclosing_method(m);
        }
        None
    }

    /// The type of the field `name` of a class around `from`, and what that class stores in it.
    fn field_values(&self, from: Node<'t>, name: &str) -> Option<(Typed, Vec<Node<'t>>)> {
        let full = format!("this.{name}");
        let mut around = enclosing_class_body(from);
        while let Some(body) = around {
            let Some((field, declared)) = field_in(self.file, body, name) else {
                around = body.parent().and_then(enclosing_class_body);
                continue;
            };
            let is_hidden =
                |n: Node<'t>| enclosing_method(n).is_some_and(|m| hides(m, self.file.source, name));
            let mut values = Vec::new();
            values.extend(declared.child_by_field_name("value"));
            for n in below(body) {
                let left = self.file.part(n, "left");
                if n.kind() == "assignment_expression"
                    && (left == full || (left == name && !is_hidden(n)))
                {
                    values.extend(n.child_by_field_name("right"));
                } else if n.kind() == "method_invocation"
                    && FILLS.contains(&self.file.part(n, "name"))
                    && self.root_name(n) == Some(name)
                    && !is_hidden(n)
                {
                    let args = n.child_by_field_name("arguments");
                    values.extend(args.map_or_else(Vec::new, children));
                }
            }
            return Some((self.here(field.child_by_field_name("type")?), values));
        }
        None
    }

    fn variable(&self, var: Node<'t>, trace: &mut Trace) -> Text {
        let name = self.file.text(var);
        if let Some(ty) = self.file.declared_type(var).map(|ty| self.here(ty)) {
            if RECEIVED.contains(&simple_type_name(&ty.name).as_str()) {
                return Text::Free;
            }
            if self.text_of_type(&ty) == Text::Fixed {
                return Text::Fixed;
            }
        }
        let Some((method, values)) = self.local(var, name) else {
            return self.own_field(var, name, trace);
        };
        let at = self.file.params(method).iter().position(|p| p.name == name);
        match at {
            Some(at) if values.is_empty() => self.parameter(method, at, name, trace),
            Some(at) => self
                .parameter(method, at, name, trace)
                .max(self.joined(values, trace)),
            None => self.joined(values, trace),
        }
    }

    /// What the callers in this class pass for a parameter.
    fn parameter(&self, method: Node<'t>, at: usize, name: &str, trace: &mut Trace) -> Text {
        if let Some((_, given)) = self.given.as_ref().filter(|(id, _)| *id == method.id()) {
            return given.get(name).copied().unwrap_or(Text::Unknown);
        }
        let called = self.file.part(method, "name");
        let count = self.file.params(method).len();
        let is_method = method.kind() == "method_declaration";
        let Some(class) = enclosing_class_body(method).filter(|_| is_method) else {
            return Text::Unknown;
        };
        let passed: Vec<Node<'t>> = below(class)
            .into_iter()
            .filter(|c| c.kind() == "method_invocation" && self.file.part(*c, "name") == called)
            .filter(|c| matches!(self.file.part(*c, "object"), "" | "this"))
            .filter_map(|c| c.child_by_field_name("arguments"))
            .map(children)
            .filter(|args| args.len() == count)
            .map(|args| args[at])
            .collect();
        self.joined(passed, trace)
    }

    fn own_field(&self, from: Node<'t>, name: &str, trace: &mut Trace) -> Text {
        if let Some((ty, values)) = self.field_values(from, name) {
            let by_type = self.text_of_type(&ty);
            if by_type == Text::Fixed {
                return Text::Fixed;
            }
            let found = self.joined(values, trace);
            // The other object was filled somewhere else.
            return if self.outside && found == Text::Unknown {
                by_type
            } else {
                found
            };
        }
        let inherited = self
            .own_classes(from)
            .into_iter()
            .find_map(|class| self.field_type(class, name));
        match inherited {
            Some((_, true)) => Text::Fixed,
            Some((ty, false)) if self.text_of_type(&ty) == Text::Fixed => Text::Fixed,
            None if name == name.to_ascii_uppercase() => Text::Fixed,
            _ => Text::Unknown,
        }
    }

    /// `ticket.title`: a text kept in an object of the application is free text.
    fn field(&self, expr: Node<'t>, trace: &mut Trace) -> Text {
        let field = self.file.part(expr, "field");
        let Some(object) = expr.child_by_field_name("object") else {
            return Text::Unknown;
        };
        if self.file.text(object) == "this" {
            return self.own_field(expr, field, trace);
        }
        // `Constants.NAME` and `names.length`
        if field == "length" || is_class_name(self.file.text(object)) {
            return Text::Fixed;
        }
        let found = self
            .type_of(object, 0)
            .and_then(|owner| self.field_type(owner, field));
        match found {
            Some((_, true)) => Text::Fixed,
            Some((ty, false)) => self.text_of_type(&ty),
            None => Text::Unknown,
        }
    }

    fn call(&self, call: Node<'t>, trace: &mut Trace) -> Text {
        let name = self.file.part(call, "name");
        let owner = self.file.part(call, "object");
        if escapes(name, owner) || gives_a_number(name) {
            return Text::Fixed;
        }
        let args = call
            .child_by_field_name("arguments")
            .map_or_else(Vec::new, children);
        let given: Vec<Text> = args.iter().map(|a| self.text(*a, trace)).collect();
        let most = given.iter().copied().max().unwrap_or(Text::Fixed);
        let is_own = matches!(owner, "" | "this" | "super");
        if TRANSLATIONS.contains(&name) && self.is_translation(is_own, owner, &args) {
            return if given[1..].contains(&Text::Free) {
                Text::Free
            } else {
                Text::Fixed
            };
        }
        let object = call.child_by_field_name("object").filter(|_| !is_own);
        let is_static = object.is_some_and(|o| {
            matches!(o.kind(), "identifier" | "field_access") && is_class_name(owner)
        });
        if is_static && joins_arguments(&simple_type_name(owner), name) {
            return most;
        }
        let receiver = object.filter(|_| !is_static).map(|o| self.text(o, trace));
        if let Some(kept) = receiver.filter(|r| *r != Text::Unknown && KEEPS_TEXT.contains(&name)) {
            return kept.max(most);
        }
        let read = match object {
            Some(o) => self
                .type_of(o, 0)
                .and_then(|class| self.follow(class, call, &given, !is_static, trace)),
            None => self
                .own_classes(call)
                .into_iter()
                .find_map(|class| self.follow(class, call, &given, self.outside, trace)),
        };
        match (read, receiver) {
            (Some(found), _) if found != Text::Unknown => found,
            // What an unread method makes of free text is still free text.
            (_, Some(Text::Free)) => Text::Free,
            _ if most == Text::Free => Text::Free,
            (None, Some(Text::Fixed)) => most,
            _ => Text::Unknown,
        }
    }

    /// `getString("title")` of a component or of a message bundle.
    fn is_translation(&self, is_own: bool, owner: &str, args: &[Node<'t>]) -> bool {
        let has_key = args
            .first()
            .is_some_and(|key| self.file.text(*key).contains('"'));
        let owner = owner.to_ascii_lowercase();
        let is_bundle = ["locali", "bundle", "messages", "i18n", "translat"]
            .iter()
            .any(|word| owner.contains(word));
        has_key && (is_own || is_bundle)
    }

    /// What the method of `class` that `call` runs gives back.
    fn follow(
        &self,
        class: Typed,
        call: Node<'t>,
        args: &[Text],
        outside: bool,
        trace: &mut Trace,
    ) -> Option<Text> {
        let hops = self.hops + 1;
        if hops > MAX_HOPS {
            return None;
        }
        let name = self.file.part(call, "name");
        let found = self.member(class, |file, class| {
            let methods = file.methods(class, name, args.len());
            let method = *methods.first()?;
            if methods.len() > 1 {
                return Some(Text::Unknown);
            }
            let names = file.params(method).into_iter().map(|p| p.name.to_owned());
            let reader = Reader {
                file,
                given: Some((method.id(), names.zip(args.iter().copied()).collect())),
                outside,
                hops,
            };
            Some(reader.returned(method, trace))
        });
        found.map(|(_, text)| text)
    }

    fn returns_in(&self, body: Node<'t>, method: Option<Node<'t>>) -> Vec<Node<'t>> {
        below(body)
            .into_iter()
            .filter(|r| r.kind() == "return_statement" && enclosing_method(*r) == method)
            .filter_map(|r| children(r).first().copied())
            .collect()
    }

    fn returned(&self, method: Node<'t>, trace: &mut Trace) -> Text {
        let Some(ty) = method.child_by_field_name("type") else {
            return Text::Unknown;
        };
        let by_type = self.text_of_type(&self.here(ty));
        if by_type == Text::Fixed {
            return Text::Fixed;
        }
        match method.child_by_field_name("body") {
            Some(body) => self.joined(self.returns_in(body, Some(method)), trace),
            None if self.outside => by_type,
            None => Text::Unknown,
        }
    }

    fn created(&self, made: Node<'t>, trace: &mut Trace) -> Text {
        let ty = self.file.part(made, "type");
        let class = simple_type_name(ty);
        // `new LoadableDetachableModel<>() { protected String load() { return x; } }`
        let body = children(made)
            .into_iter()
            .find(|c| c.kind() == "class_body");
        let getter = body.map_or_else(Vec::new, children).into_iter().find(|m| {
            m.kind() == "method_declaration"
                && matches!(self.file.part(*m, "name"), "getObject" | "load")
        });
        if let Some(getter) = getter {
            return self.returned(getter, trace);
        }
        let args = made
            .child_by_field_name("arguments")
            .map_or_else(Vec::new, children);
        match class.as_str() {
            _ if FILE_READERS.contains(&class.as_str()) => Text::Free,
            "ResourceModel" => Text::Fixed,
            "PropertyModel" if ty.contains("String") => Text::Free,
            "Model" | "String" | "StringBuffer" | "StringBuilder" | "StringReader"
            | "ArrayList" => args
                .into_iter()
                .map(|a| self.text(a, trace))
                .max()
                .unwrap_or(Text::Fixed),
            _ => Text::Unknown,
        }
    }

    /// What the label `label` shows.
    fn shown(&self, label: Node<'t>, chain: usize, trace: &mut Trace) -> Text {
        if chain > MAX_CHAIN {
            return Text::Unknown;
        }
        let part = |field: &str| label.child_by_field_name(field);
        let inner = match label.kind() {
            "parenthesized_expression" => children(label).first().copied(),
            "cast_expression" => part("value"),
            "assignment_expression" => part("right"),
            // `new Label(…).setVisible(true)` gives back the label.
            "method_invocation" => {
                let name = self.file.part(label, "name");
                part("object").filter(|_| name.starts_with("set") || name.starts_with("add"))
            }
            "object_creation_expression" => {
                let args = part("arguments").map_or_else(Vec::new, children);
                return self.joined(args.into_iter().skip(1).collect(), trace);
            }
            "identifier" => {
                let name = self.file.text(label);
                let values = match self.local(label, name) {
                    Some((_, values)) => values,
                    None => self
                        .field_values(label, name)
                        .map_or_else(Vec::new, |(_, v)| v),
                };
                // `label.add(…)` adds behaviour, not text.
                let made = values
                    .into_iter()
                    .filter(|v| v.parent().is_none_or(|p| p.kind() != "argument_list"));
                return made
                    .map(|v| self.shown(v, chain + 1, trace))
                    .max()
                    .unwrap_or(Text::Unknown);
            }
            _ => None,
        };
        inner.map_or(Text::Unknown, |label| self.shown(label, chain + 1, trace))
    }
}

impl<'a> MethodEvaluator<'a> {
    /// `call` is `label.setEscapeModelStrings(false)` and the label shows free text.
    pub(super) fn label_shows_free_text(&self, call: Node<'a>) -> bool {
        let reader = Reader {
            file: self.java_file(),
            given: None,
            outside: false,
            hops: 0,
        };
        let mut trace = Trace {
            steps: MAX_STEPS,
            open: Vec::new(),
        };
        call.child_by_field_name("object")
            .is_some_and(|label| reader.shown(label, 0, &mut trace) == Text::Free)
    }
}

#[cfg(test)]
mod tests {
    use super::super::java_rules_tests::{check, check_in, project};

    /// A page with a label for `content`, next to the methods it uses.
    fn page(content: &str, mark: &str) -> String {
        format!(
            r#"package p;
import p.Ticket.Patch;
class A extends BasePage {{
  private String name;
  private final String title = "<b>";
  A(PageParameters params, Ticket ticket, Patch patch, int id, String given) {{
    this.name = params.get("n").toString();
    boolean on = id > 1;
    String mark = on ? "&#9679;" : "&#9632;";
    StringBuilder sb = new StringBuilder("<p>");
    for (String owner : ticket.owners) {{ sb.append(owner).append("<br/>"); }}
    add(new Label("x", {content}).setEscapeModelStrings(false).setVisible(on)); //{mark}79
  }}
  private String repeat(int count, String part) {{
    StringBuilder out = new StringBuilder();
    for (int i = 0; i < count; i++) {{ out.append(part); }}
    return out.toString();
  }}
  private String lines(String text) {{ return text.replace("\n", "<br/>"); }}
  private String fromFile(File file) throws IOException {{
    return Markdown.render(new InputStreamReader(new FileInputStream(file)));
  }}
}}
"#
        )
    }

    fn show(contents: &[&str], mark: &str) {
        let (_dir, index) = project(&[(
            "Ticket.java",
            r#"package p;
public class Ticket {
  public static final String KIND = "ticket";
  public String body;
  public long number;
  public State state;
  public List<String> owners;
  private String title;
  public String getTitle() { return title == null ? "" : title; }
  public String getSafeTitle() { return Strings.escapeMarkup(title); }
  public enum State { OPEN, DONE }
  public static class Patch { public int rev; public String branch; public State state; }
}
"#,
        )]);
        for content in contents {
            check_in(&page(content, mark), &index);
        }
    }

    #[test]
    fn a_label_with_fixed_markup_needs_no_escaping() {
        show(
            &[
                r#""&nbsp;""#,
                r#"getString("gb.empty")"#,
                r#""<b>" + getString("gb.empty") + "</b>""#,
                r#"getLocalizer().getString("gb.empty", this)"#,
                r#"MessageFormat.format(getString("gb.patch"), "<b>" + patch.rev + "</b>", id)"#,
                r#""<b>" + ticket.number + "</b>" + ticket.owners.size()"#,
                r#""<i>" + ticket.state + "</i>" + patch.state.name()"#,
                "repeat(id, mark)",
                "title + Ticket.KIND",
                "Strings.escapeMarkup(ticket.body)",
                "lines(StringUtils.escapeForHtml(ticket.body, false))",
                "ticket.getSafeTitle()",
                "Model.of()",
                "new Model<String>(mark)",
                "() -> mark",
            ],
            "-",
        );
    }

    #[test]
    fn a_label_with_free_text_is_reported() {
        show(
            &[
                "ticket.body",
                "ticket.getTitle()",
                r#""<b>" + patch.branch + "</b>""#,
                r#"MessageFormat.format(getString("gb.to"), "<b>" + patch.branch + "</b>")"#,
                "sb.toString()",
                "repeat(id, ticket.body)",
                "lines(ticket.body)",
                "filter().relaxed(Markdown.render(ticket.body))",
                "Model.of(ticket.body == null ? \"\" : ticket.body)",
                "fromFile(new File(title))",
                "name",
                r#"params.get("q").toString()"#,
                "() -> ticket.body",
                "new LoadableDetachableModel<String>() { protected String load() { return ticket.body; } }",
            ],
            "+",
        );
    }

    #[test]
    fn a_label_whose_text_is_not_known_is_not_reported() {
        show(&["given", "service.find(id)"], "-");
    }

    #[test]
    fn a_label_kept_in_a_variable_is_followed() {
        check(
            r#"
class A extends Panel {
  private Label preview;
  A(HttpServletRequest req, boolean on) {
    Label line = new Label("line", "<br/>");
    line.setVisible(on);
    add(line.setEscapeModelStrings(false)); //-79
    IModel<String> empty = Model.of();
    preview = new Label("preview", empty);
    preview.setEscapeModelStrings(false); //-79
    Label found = new Label("found", req.getParameter("q"));
    found.add(new AttributeModifier("class", "wide"));
    found.setEscapeModelStrings(false); //+79
    Label escaped = new Label("found", req.getParameter("q"));
    escaped.setEscapeModelStrings(true); //-79
  }
}
"#,
        );
    }
}
