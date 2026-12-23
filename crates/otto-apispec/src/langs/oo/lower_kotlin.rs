//! Kotlin syntax to the shared program model.

use std::rc::Rc;

use super::ir::*;
use super::lower_java::dotted;
use super::room::Level;
use super::text::unescape;
use crate::ast::{self, Lang, Nd};

const MODS: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "abstract",
    "open",
    "override",
    "const",
    "lateinit",
    "data",
    "enum",
    "sealed",
    "annotation",
    "inner",
    "value",
    "suspend",
    "inline",
    "operator",
    "infix",
    "vararg",
];

struct Low {
    file: Rc<str>,
    pkg: String,
    classes: Vec<Rc<Class>>,
}

/// The end of the comment, text or character that starts at `i`.
fn past(b: &[u8], i: usize) -> Option<usize> {
    let rest = &b[i..];
    if rest.starts_with(b"//") {
        let end = rest.iter().position(|c| *c == b'\n');
        return Some(end.map_or(b.len(), |n| i + n));
    }
    if rest.starts_with(b"/*") {
        let (mut depth, mut at) = (1, i + 2);
        while at < b.len() && depth > 0 {
            let step = match &b[at..] {
                [b'/', b'*', ..] => Some(1),
                [b'*', b'/', ..] => Some(-1),
                _ => None,
            };
            depth += step.unwrap_or(0);
            at += if step.is_some() { 2 } else { 1 };
        }
        return Some(at);
    }
    let raw = rest.starts_with(b"\"\"\"");
    let end: &[u8] = match rest.first()? {
        _ if raw => b"\"\"\"",
        b'"' => b"\"",
        b'\'' => b"'",
        _ => return None,
    };
    let mut at = i + end.len();
    while at < b.len() {
        if b[at..].starts_with(end) {
            at += end.len();
            while raw && b.get(at) == Some(&b'"') {
                at += 1;
            }
            return Some(at);
        }
        at = match &b[at..] {
            [b'\\', ..] if !raw => at + 2,
            [b'$', b'{', ..] => closing(b, at + 1),
            // An open quote ends with its line.
            [b'\n', ..] if !raw => return Some(at),
            _ => at + 1,
        };
    }
    Some(b.len())
}

/// Behind the bracket that closes the one at `i`.
fn closing(b: &[u8], i: usize) -> usize {
    let Some(_level) = Level::enter(1) else {
        return b.len();
    };
    let (mut depth, mut at) = (0, i);
    while at < b.len() {
        if let Some(end) = past(b, at) {
            at = end;
            continue;
        }
        match b[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        at += 1;
        if depth <= 0 {
            return at;
        }
    }
    b.len()
}

/// The source in words the grammar reads well; lines stay as they are.
///
/// It may take `@Path("/x")` in front of a class for the value `("/x")` with an
/// annotation, so that becomes `@[Path("/x")]`, which means the same. And it
/// misses the end of the last member in `class A { fun b() {} }`, which gets a
/// semicolon.
struct Eased<'a> {
    src: &'a str,
    out: String,
    /// How much of the source is in `out`.
    done: usize,
}

impl Eased<'_> {
    fn copy(&mut self, to: usize) {
        self.out.push_str(&self.src[self.done..to]);
        self.done = to;
    }

    /// Declarations from `at` to the bracket that closes them, or to the end.
    fn declarations(&mut self, mut at: usize, top: bool) -> usize {
        let b = self.src.as_bytes();
        let Some(_level) = Level::enter(1) else {
            return b.len();
        };
        let is_name = |c: &u8| c.is_ascii_alphanumeric() || b"_`".contains(c) || *c > 127;
        let mut class = false;
        while at < b.len() {
            if let Some(end) = past(b, at) {
                at = end;
                continue;
            }
            match b[at] {
                b'}' if !top => return at,
                b'{' if class => {
                    class = false;
                    at = self.members(at);
                }
                b'(' | b'[' | b'{' => at = closing(b, at),
                b'@' if top => {
                    let name = at + 1;
                    let more = |c: &u8| is_name(c) || *c == b'.';
                    let len = b[name..].iter().position(|c| !more(c));
                    let end = len.map_or(b.len(), |n| name + n);
                    at = end;
                    if end > name && b.get(end) == Some(&b'(') {
                        at = closing(b, end);
                        self.copy(name);
                        self.out.push('[');
                        self.copy(at);
                        self.out.push(']');
                    }
                }
                c if is_name(&c) => {
                    let len = b[at..].iter().position(|c| !is_name(c));
                    let end = len.map_or(b.len(), |n| at + n);
                    match &self.src[at..end] {
                        "class" | "interface" | "object" => class = !self.src[..at].ends_with(':'),
                        "fun" | "val" | "var" | "init" | "constructor" => class = false,
                        _ => {}
                    }
                    at = end;
                }
                _ => at += 1,
            }
        }
        at
    }

    /// The body of a class whose bracket is at `open`.
    fn members(&mut self, open: usize) -> usize {
        let end = self.declarations(open + 1, false);
        let inside = &self.src[(open + 1).min(end)..end];
        let text = inside.trim_end();
        let one_line = !inside[text.len()..].contains('\n');
        if one_line && !text.is_empty() && !text.ends_with(';') && end < self.src.len() {
            self.copy(end);
            self.out.push(';');
        }
        (end + 1).min(self.src.len())
    }
}

fn eased(src: &str) -> String {
    let mut to = Eased {
        src,
        out: String::with_capacity(src.len() + 32),
        done: 0,
    };
    to.declarations(0, true);
    to.copy(src.len());
    to.out
}

/// Whether `get` or `set` in front of `rest` makes the accessor of a property and
/// is not the call of a function with that name.
fn is_accessor(word: &str, rest: &str) -> bool {
    let Some(inside) = rest.trim_start_matches([' ', '\t']).strip_prefix('(') else {
        // `get { .. }` and `get<Item> { .. }` are calls.
        return !rest.trim_start().starts_with(['{', '<', '.']);
    };
    let Some((inside, after)) = inside.split_once(')') else {
        return false;
    };
    let named = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
    let fits = match word {
        "get" => inside.trim().is_empty(),
        _ => named(inside.split(':').next().unwrap_or("").trim()),
    };
    fits && after.trim_start().starts_with(['=', '{', ':'])
}

/// The grammar takes `get("/x") { .. }` on the line below `val a = b()` for the
/// accessor of `a` and loses the function around it. A semicolon parts the two.
fn parted(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 16);
    // Whether the last statement at each depth of brackets is a property.
    let mut open = vec![false];
    let (mut at, mut done, mut fresh) = (0, 0, true);
    while at < b.len() {
        if let Some(end) = past(b, at) {
            fresh &= b[at] == b'/';
            at = end;
            continue;
        }
        let c = b[at];
        if c.is_ascii_alphabetic() || c == b'_' || c > 127 {
            let more = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_' || *c > 127;
            let len = b[at..].iter().position(|c| !more(c));
            let end = len.map_or(b.len(), |n| at + n);
            let word = &src[at..end];
            if let Some(last) = open.last_mut() {
                if matches!(word, "get" | "set")
                    && fresh
                    && *last
                    && !is_accessor(word, &src[end..])
                {
                    out.push_str(&src[done..at]);
                    out.push(';');
                    done = at;
                }
                if matches!(word, "val" | "var") {
                    *last = true;
                } else if fresh
                    && !MODS.contains(&word)
                    && !matches!(word, "by" | "as" | "is" | "in")
                {
                    *last = false;
                }
            }
            fresh = false;
            at = end;
            continue;
        }
        match c {
            b'\n' => fresh = true,
            b' ' | b'\t' | b'\r' => {}
            b'(' | b'[' | b'{' => {
                open.push(false);
                fresh = false;
            }
            b')' | b']' | b'}' => {
                if open.len() > 1 {
                    open.pop();
                }
                fresh = false;
            }
            _ => fresh = false,
        }
        at += 1;
    }
    out.push_str(&src[done..]);
    out
}

pub(crate) fn lower(src: &str, rel: &str) -> Option<Unit> {
    let file = ast::parse(Lang::Kotlin, parted(&eased(src)), rel, "", false)?;
    let root = ast::root(&file);
    let mut low = Low {
        file: Rc::from(rel),
        pkg: String::new(),
        classes: Vec::new(),
    };
    let mut unit = Unit {
        file: Rc::clone(&low.file),
        tongue: Tongue::Kotlin,
        pkg: String::new(),
        imports: Vec::new(),
        classes: Vec::new(),
        funcs: Vec::new(),
        fields: Vec::new(),
        stmts: Vec::new(),
    };
    for kid in root.kids() {
        low.top(&kid, &mut unit);
    }
    unit.pkg = low.pkg;
    unit.classes = low.classes;
    Some(unit)
}

#[derive(Default)]
struct Body {
    fields: Vec<Field>,
    methods: Vec<Rc<Func>>,
    ctors: Vec<Rc<Func>>,
    inits: Vec<Stmt>,
    items: Vec<EnumItem>,
}

fn is_type(kind: &str) -> bool {
    matches!(
        kind,
        "user_type"
            | "nullable_type"
            | "non_nullable_type"
            | "parenthesized_type"
            | "function_type"
    )
}

/// Whether a node is an expression rather than a type, a name or a modifier.
fn is_value(node: &Nd) -> bool {
    !is_type(node.kind())
        && !matches!(
            node.kind(),
            "modifiers"
                | "parameter_modifiers"
                | "type_parameters"
                | "type_constraints"
                | "variable_declaration"
                | "multi_variable_declaration"
                | "getter"
                | "setter"
                | "property_delegate"
                | "annotation"
                | "label"
        )
}

impl Low {
    /// One declaration or statement of a file.
    fn top(&mut self, kid: &Nd, unit: &mut Unit) {
        let Some(_level) = Level::enter(kid.line()) else {
            return;
        };
        match kid.kind() {
            "package_header" => {
                self.pkg = kid
                    .kids()
                    .first()
                    .map(|n| n.text().to_owned())
                    .unwrap_or_default();
            }
            "import" => {
                let kids = kid.kids();
                if let Some(path) = kids.first() {
                    unit.imports.push(Import {
                        path: path.text().to_owned(),
                        alias: kids.get(1).map(|a| a.text().to_owned()),
                        all: kid.has_token("*") || kid.text().trim_end().ends_with(".*"),
                    });
                }
            }
            "function_declaration" => {
                let func = self.func(kid, None);
                unit.funcs.push(Rc::new(func));
            }
            "property_declaration" => unit.fields.extend(self.property(kid)),
            "class_declaration" | "object_declaration" => self.class(kid, None),
            // What the grammar could not place still holds declarations.
            "ERROR" => {
                for inner in kid.kids() {
                    self.top(&inner, unit);
                }
            }
            _ => {
                let mut out = Vec::new();
                self.stmt(kid, &mut out);
                unit.stmts.extend(out);
            }
        }
    }

    fn class(&mut self, node: &Nd, outer: Option<&str>) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        let (annos, mods) = self.modifiers(node);
        let name = match node.kind() {
            "companion_object" => {
                let given = node.field_text("name");
                if given.is_empty() {
                    "Companion".to_owned()
                } else {
                    given
                }
            }
            _ => node.field_text("name"),
        };
        let has = |m: &str| mods.iter().any(|x| x == m);
        let kind = if node.is("object_declaration") || node.is("companion_object") {
            Kind::Object
        } else if node.has_token("interface") {
            Kind::Interface
        } else if has("enum") || node.kid("enum_class_body").is_some() {
            Kind::Enum
        } else if has("annotation") {
            Kind::Annotation
        } else {
            Kind::Class
        };
        let fq = match outer {
            Some(outer) => format!("{outer}.{name}"),
            None if self.pkg.is_empty() => name.clone(),
            None => format!("{}.{name}", self.pkg),
        };
        let mut body = Body::default();
        let mut params = Vec::new();
        if let Some(ctor) = node.kid("primary_constructor") {
            for list in ctor.kids().into_iter().filter(|k| k.is("class_parameters")) {
                for p in list.kids() {
                    if !p.is("class_parameter") {
                        continue;
                    }
                    let (annos, mods) = self.modifiers(&p);
                    let kids = p.kids();
                    let param = Param {
                        name: kids
                            .iter()
                            .find(|k| k.is("identifier"))
                            .map(|k| k.text().to_owned())
                            .unwrap_or_default(),
                        ty: kids.iter().find(|k| is_type(k.kind())).map(ty),
                        default: kids
                            .iter()
                            .skip_while(|k| !is_type(k.kind()))
                            .nth(1)
                            .map(|v| self.expr(v)),
                        annos,
                        mods,
                    };
                    if p.has_token("val") || p.has_token("var") {
                        body.fields.push(Field {
                            name: param.name.clone(),
                            ty: param.ty.clone(),
                            init: param.default.clone(),
                            annos: param.annos.clone(),
                            mods: param.mods.clone(),
                            line: p.line(),
                            doc: None,
                            param: true,
                            optional: param.default.is_some(),
                        });
                    }
                    params.push(param);
                }
            }
        }
        let mut super_args = Vec::new();
        let parents = self.parents(node, &mut super_args);
        for kid in node.kids() {
            if kid.is("class_body") || kid.is("enum_class_body") {
                self.members(&kid, &fq, &mut body);
            }
        }
        if !params.is_empty() {
            body.ctors.insert(
                0,
                Rc::new(Func {
                    name: name.clone(),
                    params,
                    ret: None,
                    receiver: None,
                    generics: Vec::new(),
                    body: Some(Vec::new()),
                    annos: Vec::new(),
                    mods: vec!["primary".to_owned()],
                    line: node.line(),
                    doc: None,
                    owner: Some(fq.clone()),
                    file: Rc::clone(&self.file),
                    chain: None,
                }),
            );
        }
        self.classes.push(Rc::new(Class {
            name,
            fq,
            pkg: self.pkg.clone(),
            outer: outer.map(str::to_owned),
            kind,
            tongue: Tongue::Kotlin,
            generics: generics(node),
            parents,
            super_args,
            annos,
            mods,
            fields: body.fields,
            methods: body.methods,
            ctors: body.ctors,
            inits: body.inits,
            items: body.items,
            file: Rc::clone(&self.file),
            line: node.line(),
            doc: node.doc(),
        }));
    }

    fn parents(&mut self, node: &Nd, super_args: &mut Vec<Arg>) -> Vec<Type> {
        let mut out = Vec::new();
        let Some(list) = node.kid("delegation_specifiers") else {
            return out;
        };
        for spec in list.kids() {
            for kid in spec.kids() {
                match kid.kind() {
                    "constructor_invocation" => {
                        for part in kid.kids() {
                            if part.is("value_arguments") {
                                *super_args = self.args(&part);
                            } else {
                                out.push(ty(&part));
                            }
                        }
                    }
                    "explicit_delegation" => {
                        out.extend(kid.kids().iter().find(|k| is_type(k.kind())).map(ty));
                    }
                    k if is_type(k) => out.push(ty(&kid)),
                    _ => {}
                }
            }
        }
        out
    }

    fn members(&mut self, node: &Nd, fq: &str, out: &mut Body) {
        for member in node.kids() {
            match member.kind() {
                "function_declaration" => {
                    let func = self.func(&member, Some(fq));
                    out.methods.push(Rc::new(func));
                }
                "property_declaration" => {
                    let fields = self.property(&member);
                    out.fields.extend(fields);
                }
                "anonymous_initializer" => {
                    for block in member.kids() {
                        let stmts = self.block(&block);
                        out.inits.extend(stmts);
                    }
                }
                "secondary_constructor" => {
                    let params = member
                        .kid("function_value_parameters")
                        .map(|p| self.params(&p))
                        .unwrap_or_default();
                    let (annos, mods) = self.modifiers(&member);
                    let call = member.kid("constructor_delegation_call");
                    let chain = call.map(|call| {
                        let args = call.kid("value_arguments");
                        let args = args.map(|a| self.args(&a)).unwrap_or_default();
                        match call.text().starts_with("super") {
                            true => Chain::Parent(args),
                            false => Chain::Own(args),
                        }
                    });
                    out.ctors.push(Rc::new(Func {
                        name: last_part(fq).to_owned(),
                        params,
                        ret: None,
                        receiver: None,
                        generics: Vec::new(),
                        body: Some(
                            member
                                .kid("block")
                                .map(|b| self.block(&b))
                                .unwrap_or_default(),
                        ),
                        annos,
                        mods,
                        line: member.line(),
                        doc: None,
                        owner: Some(fq.to_owned()),
                        file: Rc::clone(&self.file),
                        chain,
                    }));
                }
                "enum_entry" => {
                    let (annos, _) = self.modifiers(&member);
                    out.items.push(EnumItem {
                        name: member
                            .kid("identifier")
                            .map(|n| n.text().to_owned())
                            .unwrap_or_default(),
                        args: member
                            .kid("value_arguments")
                            .map(|a| self.args(&a))
                            .unwrap_or_default(),
                        annos,
                    });
                }
                "class_declaration" | "object_declaration" | "companion_object" => {
                    self.class(&member, Some(fq));
                }
                "ERROR" => self.members(&member, fq, out),
                _ => {}
            }
        }
    }

    fn func(&mut self, node: &Nd, owner: Option<&str>) -> Func {
        let (annos, mods) = self.modifiers(node);
        let mut receiver = None;
        let mut ret = None;
        let mut params = Vec::new();
        let mut body = None;
        let mut after_params = false;
        for kid in node.kids() {
            match kid.kind() {
                "function_value_parameters" => {
                    params = self.params(&kid);
                    after_params = true;
                }
                "function_body" => {
                    let inner = kid.kids().into_iter().next();
                    body = Some(match inner {
                        Some(b) if b.is("block") => {
                            // Braces without a type give nothing back.
                            ret.get_or_insert_with(|| Type::plain("Unit"));
                            self.block(&b)
                        }
                        Some(e) => {
                            let value = self.expr(&e);
                            vec![Stmt::Expr(Expr::new(e.line(), Ex::Ret(Some(value))))]
                        }
                        None => Vec::new(),
                    });
                }
                k if is_type(k) => {
                    if after_params {
                        ret = Some(ty(&kid));
                    } else {
                        receiver = Some(ty(&kid));
                    }
                }
                _ => {}
            }
        }
        Func {
            name: node.field_text("name").trim_matches('`').to_owned(),
            params,
            ret,
            receiver,
            generics: generics(node),
            body,
            annos,
            mods,
            line: node.line(),
            doc: node.doc(),
            owner: owner.map(str::to_owned),
            file: Rc::clone(&self.file),
            chain: None,
        }
    }

    fn params(&mut self, node: &Nd) -> Vec<Param> {
        let mut out: Vec<Param> = Vec::new();
        let mut annos = Vec::new();
        let mut mods = Vec::new();
        for kid in node.kids() {
            match kid.kind() {
                "parameter_modifiers" => {
                    for a in kid.kids() {
                        annos.extend(self.annotation(&a));
                        if a.is("parameter_modifier") {
                            mods.push(a.text().to_owned());
                        }
                    }
                }
                "parameter" => {
                    let kids = kid.kids();
                    let is_vararg = mods.iter().any(|m: &String| m == "vararg");
                    let declared = kids.iter().find(|k| is_type(k.kind())).map(ty);
                    out.push(Param {
                        name: kids
                            .iter()
                            .find(|k| k.is("identifier"))
                            .map(|k| k.text().to_owned())
                            .unwrap_or_default(),
                        ty: if is_vararg {
                            declared.map(Type::array)
                        } else {
                            declared
                        },
                        annos: std::mem::take(&mut annos),
                        default: None,
                        mods: std::mem::take(&mut mods),
                    });
                }
                _ => {
                    let value = self.expr(&kid);
                    if let Some(last) = out.last_mut() {
                        last.default = Some(value);
                    }
                }
            }
        }
        out
    }

    fn property(&mut self, node: &Nd) -> Vec<Field> {
        let (annos, mods) = self.modifiers(node);
        let mut init = None;
        let mut names: Vec<(String, Option<Type>)> = Vec::new();
        for kid in node.kids() {
            match kid.kind() {
                "variable_declaration" => names.push(variable(&kid)),
                "multi_variable_declaration" => {
                    names.extend(kid.kids().iter().map(variable));
                }
                "property_delegate" => {
                    if let Some(e) = kid.kids().first() {
                        init = Some(self.expr(e));
                    }
                }
                "getter" => {
                    for b in kid.kids().iter().filter(|k| k.is("function_body")) {
                        if let Some(inner) = b.kids().first() {
                            init = Some(if inner.is("block") {
                                let stmts = self.block(inner);
                                Expr::new(inner.line(), Ex::Do(stmts))
                            } else {
                                self.expr(inner)
                            });
                        }
                    }
                }
                _ if is_value(&kid) && !names.is_empty() => init = Some(self.expr(&kid)),
                _ => {}
            }
        }
        let single = names.len() == 1;
        names
            .into_iter()
            .map(|(name, ty)| Field {
                name,
                ty,
                init: if single { init.clone() } else { None },
                annos: annos.clone(),
                mods: mods.clone(),
                line: node.line(),
                doc: node.doc(),
                param: false,
                optional: init.is_some(),
            })
            .collect()
    }

    fn modifiers(&mut self, node: &Nd) -> (Vec<Anno>, Vec<String>) {
        let mut annos = Vec::new();
        let mut mods = Vec::new();
        for list in node.kids().into_iter().filter(|k| k.is("modifiers")) {
            for kid in list.kids() {
                if kid.is("annotation") {
                    annos.extend(self.annotation(&kid));
                } else if MODS.contains(&kid.text()) {
                    mods.push(kid.text().to_owned());
                }
            }
        }
        (annos, mods)
    }

    fn annotation(&mut self, node: &Nd) -> Vec<Anno> {
        let mut out = Vec::new();
        if !node.is("annotation") {
            return out;
        }
        for kid in node.kids() {
            let (name, args) = match kid.kind() {
                "constructor_invocation" => {
                    let parts = kid.kids();
                    let name = parts.iter().find(|p| is_type(p.kind())).map(ty);
                    let args = parts
                        .iter()
                        .find(|p| p.is("value_arguments"))
                        .map(|a| self.args(a))
                        .unwrap_or_default();
                    (name, one_value(args))
                }
                k if is_type(k) => (Some(ty(&kid)), Vec::new()),
                _ => continue,
            };
            if let Some(name) = name {
                out.push(Anno {
                    name: name.simple().to_owned(),
                    types: name.args,
                    args,
                    line: node.line(),
                });
            }
        }
        out
    }

    fn args(&mut self, node: &Nd) -> Vec<Arg> {
        let mut out = Vec::new();
        for a in node.kids() {
            if !a.is("value_argument") {
                continue;
            }
            let kids = a.kids();
            let named = a.has_token("=") && kids.len() > 1;
            if let Some(value) = kids.last() {
                out.push(Arg {
                    name: named.then(|| kids[0].text().to_owned()),
                    value: self.expr(value),
                });
            }
        }
        out
    }

    fn block(&mut self, node: &Nd) -> Vec<Stmt> {
        let mut out = Vec::new();
        for kid in node.kids() {
            self.stmt(&kid, &mut out);
        }
        out
    }

    fn branch(&mut self, node: &Nd) -> Vec<Stmt> {
        if node.is("block") {
            return self.block(node);
        }
        let mut out = Vec::new();
        self.stmt(node, &mut out);
        out
    }

    fn stmt(&mut self, node: &Nd, out: &mut Vec<Stmt>) {
        let Some(_level) = Level::enter(node.line()) else {
            return;
        };
        match node.kind() {
            "property_declaration" => {
                let mut names = Vec::new();
                let mut value = None;
                let mut unpack = false;
                for kid in node.kids() {
                    match kid.kind() {
                        "variable_declaration" => names.push(variable(&kid)),
                        "multi_variable_declaration" => {
                            unpack = true;
                            names.extend(kid.kids().iter().map(variable));
                        }
                        "property_delegate" => {
                            if let Some(e) = kid.kids().first() {
                                value = Some(self.expr(e));
                            }
                        }
                        _ if is_value(&kid) && !names.is_empty() => value = Some(self.expr(&kid)),
                        _ => {}
                    }
                }
                if unpack {
                    if let Some(value) = value {
                        out.push(Stmt::Unpack(
                            names.into_iter().map(|(n, _)| n).collect(),
                            value,
                        ));
                    }
                } else if let Some((name, ty)) = names.into_iter().next() {
                    out.push(Stmt::Let { name, ty, value });
                }
            }
            "function_declaration" => {
                let func = self.func(node, None);
                out.push(Stmt::Func(Rc::new(func)));
            }
            "class_declaration" | "object_declaration" => self.class(node, None),
            "for_statement" => {
                let kids = node.kids();
                let mut body = Vec::new();
                let declared = kids
                    .iter()
                    .find(|k| k.is("variable_declaration") || k.is("multi_variable_declaration"));
                let (name, item) = match declared {
                    Some(k) => taken_apart(k, 0, &mut body),
                    None => (String::new(), None),
                };
                let rest: Vec<&Nd> = kids.iter().filter(|k| is_value(k)).collect();
                if let Some(over) = rest.first() {
                    let over = self.expr(over);
                    body.extend(rest.get(1).map(|b| self.branch(b)).unwrap_or_default());
                    out.push(Stmt::For(name, item, over, body));
                }
            }
            "while_statement" | "do_while_statement" => {
                let mut body = Vec::new();
                for kid in node.kids() {
                    if !kid.is("label") {
                        body.extend(self.branch(&kid));
                    }
                }
                out.push(Stmt::Loop(body));
            }
            "type_alias" => {}
            "ERROR" => {
                for inner in node.kids() {
                    self.stmt(&inner, out);
                }
            }
            _ => {
                let e = self.expr(node);
                out.push(Stmt::Expr(e));
            }
        }
    }

    fn lambda(&mut self, node: &Nd) -> Expr {
        let mut params = Vec::new();
        let mut body = Vec::new();
        for kid in node.kids() {
            if kid.is("lambda_parameters") {
                for (i, p) in kid.kids().iter().enumerate() {
                    let (name, ty) = taken_apart(p, i, &mut body);
                    params.push(Param {
                        name,
                        ty,
                        ..Param::default()
                    });
                }
            } else {
                self.stmt(&kid, &mut body);
            }
        }
        Expr::new(
            node.line(),
            Ex::Lambda(Rc::new(Lambda {
                params,
                body,
                line: node.line(),
                annos: Vec::new(),
            })),
        )
    }

    fn call(&mut self, node: &Nd) -> Ex {
        let kids = node.kids();
        let Some(callee) = kids.first() else {
            return Ex::Null;
        };
        let mut types = Vec::new();
        let mut args = Vec::new();
        let mut lambda = None;
        let mut has_args = false;
        for kid in &kids[1..] {
            match kid.kind() {
                "type_arguments" => types = kid.kids().iter().map(projection).collect(),
                "value_arguments" => {
                    has_args = true;
                    args = self.args(kid);
                }
                "annotated_lambda" => {
                    lambda = kid
                        .kids()
                        .into_iter()
                        .find(|k| k.is("lambda_literal"))
                        .map(|l| self.lambda(&l));
                }
                _ => {}
            }
        }
        // `f(a) { }` can come as a call of `f(a)`; it is one call with one more argument.
        if !has_args && types.is_empty() && callee.is("call_expression") {
            let inner = self.expr(callee);
            if let (Ex::Call(call), Some(l)) = (&*inner.ex, &lambda) {
                let mut call = call.clone();
                call.args.push(Arg {
                    name: None,
                    value: l.clone(),
                });
                return Ex::Call(call);
            }
        }
        args.extend(lambda.map(|value| Arg { name: None, value }));
        match callee.kind() {
            "identifier" => Ex::Call(Call {
                recv: None,
                name: callee.text().trim_matches('`').to_owned(),
                types,
                args,
            }),
            "navigation_expression" => {
                let parts = callee.kids();
                match (parts.first(), parts.last()) {
                    (Some(target), Some(name)) if parts.len() > 1 => Ex::Call(Call {
                        recv: Some(self.expr(target)),
                        name: name.text().trim_matches('`').to_owned(),
                        types,
                        args,
                    }),
                    _ => Ex::Null,
                }
            }
            _ => Ex::Invoke(self.expr(callee), args),
        }
    }

    fn string(&mut self, node: &Nd) -> Ex {
        let raw = node.is("multiline_string_literal");
        let mut pieces: Vec<Piece> = Vec::new();
        let mut run = String::new();
        for kid in node.kids() {
            // The grammar misses `$name` right behind some characters, and may cut
            // the text there.
            if kid.is("string_content") {
                run.push_str(kid.text());
                continue;
            }
            pieces.extend(holes(&std::mem::take(&mut run), kid.line()));
            if kid.is("interpolation") {
                if let Some(e) = kid.kids().first() {
                    pieces.push(Piece::Hole(self.expr(e)));
                } else {
                    // `$name` whose name the grammar keeps as a token.
                    let name = kid.text().trim_start_matches('$').to_owned();
                    pieces.push(Piece::Hole(Expr::new(kid.line(), Ex::Name(name))));
                }
                continue;
            }
            let text = if raw {
                kid.text().to_owned()
            } else {
                unescape(kid.text())
            };
            if let Some(Piece::Text(last)) = pieces.last_mut() {
                last.push_str(&text);
            } else {
                pieces.push(Piece::Text(text));
            }
        }
        pieces.extend(holes(&run, node.line()));
        Ex::Str(pieces)
    }

    fn expr(&mut self, node: &Nd) -> Expr {
        let mut line = node.line();
        let Some(_level) = Level::enter(line) else {
            return Expr::unknown(line);
        };
        let ex = match node.kind() {
            "string_literal" | "multiline_string_literal" => self.string(node),
            "character_literal" => {
                Ex::Str(vec![Piece::Text(unescape(node.text().trim_matches('\'')))])
            }
            "number_literal" => {
                let digits: String = node.text().chars().filter(char::is_ascii_digit).collect();
                digits.parse().map_or(Ex::Float, Ex::Int)
            }
            "float_literal" => Ex::Float,
            "identifier" => match node.text() {
                "true" => Ex::Bool(true),
                "false" => Ex::Bool(false),
                "null" => Ex::Null,
                name => Ex::Name(name.trim_matches('`').to_owned()),
            },
            "this_expression" | "super_expression" => Ex::This,
            "navigation_expression" => {
                let kids = node.kids();
                match (kids.first(), kids.last()) {
                    (Some(target), Some(name)) if kids.len() > 1 => {
                        if node.has_token("::") && name.text() == "class" {
                            Ex::TypeOf(Type::plain(target.text()))
                        } else if node.has_token("::") {
                            Ex::Ref(Some(self.expr(target)), name.text().to_owned())
                        } else {
                            Ex::Member(self.expr(target), name.text().trim_matches('`').to_owned())
                        }
                    }
                    (Some(target), _) => {
                        // `X::class` keeps `class` as a token.
                        if node.text().trim_end().ends_with("::class") {
                            Ex::TypeOf(Type::plain(target.text()))
                        } else {
                            return self.expr(target);
                        }
                    }
                    _ => Ex::Null,
                }
            }
            "callable_reference" => {
                let target = node.kids().iter().find(|k| is_type(k.kind())).map(ty);
                if node.has_token("class") || node.text().trim_end().ends_with("::class") {
                    let kids = node.kids();
                    Ex::TypeOf(
                        target
                            .or_else(|| kids.first().map(|k| Type::plain(k.text())))
                            .unwrap_or_default(),
                    )
                } else {
                    let name = node.text().rsplit("::").next().unwrap_or("").trim();
                    let left = node.text().split("::").next().unwrap_or("").trim();
                    let target = (!left.is_empty()).then(|| dotted(line, left));
                    Ex::Ref(target, name.to_owned())
                }
            }
            "call_expression" => {
                line = name_line(node);
                self.call(node)
            }
            "lambda_literal" => return self.lambda(node),
            "annotated_lambda" => match node.kid("lambda_literal") {
                Some(l) => return self.lambda(&l),
                None => Ex::Null,
            },
            "anonymous_function" => {
                let params = node
                    .kid("function_value_parameters")
                    .map(|p| self.params(&p))
                    .unwrap_or_default();
                let body = match node
                    .kid("function_body")
                    .and_then(|b| b.kids().into_iter().next())
                {
                    Some(b) if b.is("block") => self.block(&b),
                    Some(e) => vec![Stmt::Expr(self.expr(&e))],
                    None => Vec::new(),
                };
                Ex::Lambda(Rc::new(Lambda {
                    params,
                    body,
                    line,
                    annos: Vec::new(),
                }))
            }
            "infix_expression" => {
                let kids = node.kids();
                if kids.len() == 3 {
                    let l = self.expr(&kids[0]);
                    let r = self.expr(&kids[2]);
                    Ex::Infix(l, kids[1].text().to_owned(), r)
                } else {
                    Ex::Other(kids.iter().map(|k| self.expr(k)).collect())
                }
            }
            "binary_expression" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => {
                    let grouped = r.is("parenthesized_expression");
                    let l = self.expr(&l);
                    let r = self.expr(&r);
                    if node.field_text("operator") == "?:" {
                        Ex::Else(l, r)
                    } else {
                        with_type(&l, &r, grouped).unwrap_or(Ex::Infix(
                            l,
                            node.field_text("operator"),
                            r,
                        ))
                    }
                }
                _ => Ex::Null,
            },
            "as_expression" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => Ex::Cast(self.expr(&l), ty(&r)),
                _ => Ex::Null,
            },
            "assignment" => match (node.field("left"), node.field("right")) {
                (Some(l), Some(r)) => {
                    let l = self.expr(&l);
                    let r = self.expr(&r);
                    Ex::Assign(l, node.field_text("operator"), r)
                }
                _ => Ex::Null,
            },
            "unary_expression" => {
                let op = node.field_text("operator");
                match node.field("argument") {
                    Some(a) => {
                        let inner = self.expr(&a);
                        if op == "!!" {
                            return inner;
                        }
                        match &*inner.ex {
                            Ex::Int(n) if op == "-" => Ex::Int(-n),
                            _ => Ex::Other(vec![inner]),
                        }
                    }
                    None => Ex::Null,
                }
            }
            "parenthesized_expression" | "spread_expression" => match node.kids().first() {
                Some(inner) => return self.expr(inner),
                None => Ex::Null,
            },
            "annotated_expression" | "labeled_expression" => match node.kids().last() {
                Some(inner) => return self.expr(inner),
                None => Ex::Null,
            },
            "index_expression" => {
                let kids = node.kids();
                match kids.first() {
                    Some(target) => {
                        let target = self.expr(target);
                        Ex::Index(target, kids[1..].iter().map(|k| self.expr(k)).collect())
                    }
                    None => Ex::Null,
                }
            }
            "if_expression" => {
                let test = node.field("condition");
                let mut branches: Vec<Vec<Stmt>> = Vec::new();
                for kid in node.kids() {
                    if Some(&kid) != test.as_ref() {
                        branches.push(self.branch(&kid));
                    }
                }
                let test = match test {
                    Some(t) => self.expr(&t),
                    None => Expr::new(line, Ex::Null),
                };
                let mut branches = branches.into_iter();
                Ex::If(
                    test,
                    branches.next().unwrap_or_default(),
                    branches.next().unwrap_or_default(),
                )
            }
            "when_expression" => {
                let mut subject = None;
                let mut branches = Vec::new();
                for kid in node.kids() {
                    if kid.is("when_subject") {
                        if let Some(e) = kid.kids().iter().rev().find(|k| is_value(k)) {
                            subject = Some(self.expr(e));
                        }
                    } else if let Some((body, tests)) = kid.kids().split_last() {
                        let plain = |t: &Nd| !t.is("range_test") && !t.is("type_test");
                        let labels = tests
                            .iter()
                            .all(plain)
                            .then(|| tests.iter().map(|t| self.expr(t)).collect());
                        branches.push(Branch {
                            labels,
                            body: self.branch(body),
                        });
                    }
                }
                Ex::Pick(subject, branches)
            }
            "try_expression" => {
                let mut body = Vec::new();
                let mut catches = Vec::new();
                for kid in node.kids() {
                    if kid.is("block") {
                        body = self.block(&kid);
                    } else if let Some(b) = kid.kid("block") {
                        if kid.is("catch_block") {
                            catches.push(self.block(&b));
                        } else {
                            body.extend(self.block(&b));
                        }
                    }
                }
                Ex::Try(body, catches)
            }
            "return_expression" => {
                let label = node.field("label");
                let value = node
                    .kids()
                    .into_iter()
                    .find(|k| Some(k) != label.as_ref())
                    .map(|v| self.expr(&v));
                Ex::Ret(value)
            }
            "throw_expression" => match node.kids().first() {
                Some(e) => Ex::Throw(self.expr(e)),
                None => Ex::Null,
            },
            "object_literal" => {
                let mut super_args = Vec::new();
                let parents = self.parents(node, &mut super_args);
                let fq = format!("{}#{}:{line}", self.pkg, self.file);
                let mut body = Body::default();
                if let Some(b) = node.kid("class_body") {
                    self.members(&b, &fq, &mut body);
                }
                let made = parents.first().cloned().unwrap_or_default();
                let class = Rc::new(Class {
                    name: made.simple().to_owned(),
                    fq,
                    pkg: self.pkg.clone(),
                    outer: None,
                    kind: Kind::Class,
                    tongue: Tongue::Kotlin,
                    generics: Vec::new(),
                    parents,
                    super_args: super_args.clone(),
                    annos: Vec::new(),
                    mods: Vec::new(),
                    fields: body.fields,
                    methods: body.methods,
                    ctors: Vec::new(),
                    inits: body.inits,
                    items: Vec::new(),
                    file: Rc::clone(&self.file),
                    line,
                    doc: None,
                });
                self.classes.push(Rc::clone(&class));
                Ex::New(New {
                    ty: made,
                    args: super_args,
                    init: Vec::new(),
                    items: Vec::new(),
                    body: Some(class),
                })
            }
            "collection_literal" => Ex::List(node.kids().iter().map(|k| self.expr(k)).collect()),
            "block" => {
                let stmts = self.block(node);
                Ex::Do(stmts)
            }
            k if is_type(k) => return dotted(line, &ty(node).name),
            _ => Ex::Other(node.kids().iter().map(|k| self.expr(k)).collect()),
        };
        Expr::new(line, ex)
    }
}

/// What a loop or a lambda calls a value. One taken apart, as in `(path, handler)`,
/// gets a name of its own, and its parts theirs at the start of the body.
fn taken_apart(node: &Nd, i: usize, body: &mut Vec<Stmt>) -> (String, Option<Type>) {
    if !node.is("multi_variable_declaration") {
        return variable(node);
    }
    let whole = format!("$part{i}");
    let names = node.kids().iter().map(|k| variable(k).0).collect();
    let value = Expr::new(node.line(), Ex::Name(whole.clone()));
    body.push(Stmt::Unpack(names, value));
    (whole, None)
}

fn variable(node: &Nd) -> (String, Option<Type>) {
    let kids = node.kids();
    (
        kids.iter()
            .find(|k| k.is("identifier"))
            .map(|k| k.text().trim_matches('`').to_owned())
            .unwrap_or_default(),
        kids.iter().find(|k| is_type(k.kind())).map(ty),
    )
}

fn projection(node: &Nd) -> Type {
    if is_type(node.kind()) {
        return ty(node);
    }
    node.kids()
        .iter()
        .find(|k| is_type(k.kind()))
        .map(ty)
        .unwrap_or_else(|| Type::plain("*"))
}

fn ty(node: &Nd) -> Type {
    let Some(_level) = Level::enter(node.line()) else {
        return Type::default();
    };
    match node.kind() {
        "user_type" => {
            let mut names = Vec::new();
            let mut args = Vec::new();
            for kid in node.kids() {
                if kid.is("identifier") {
                    names.push(kid.text().to_owned());
                } else if kid.is("type_arguments") {
                    args = kid.kids().iter().map(projection).collect();
                }
            }
            Type::of(&names.join("."), args)
        }
        "nullable_type" => {
            let mut inner = first_type(node);
            inner.nullable = true;
            inner
        }
        "non_nullable_type" | "parenthesized_type" => first_type(node),
        "function_type" => {
            let mut receiver = None;
            let mut args = Vec::new();
            let mut after = false;
            for kid in node.kids() {
                if kid.is("function_type_parameters") {
                    after = true;
                    for p in kid.kids() {
                        if is_type(p.kind()) {
                            args.push(ty(&p));
                        } else {
                            args.push(first_type(&p));
                        }
                    }
                } else if is_type(kid.kind()) {
                    if after {
                        args.push(ty(&kid));
                    } else {
                        receiver = Some(ty(&kid));
                    }
                }
            }
            match receiver {
                Some(r) => {
                    args.insert(0, r);
                    Type::of("fn.", args)
                }
                None => Type::of("fn", args),
            }
        }
        _ => Type::plain(node.text()),
    }
}

/// The line of the name a call calls, which in a chain is not the first one.
fn name_line(node: &Nd) -> u32 {
    let mut at = node.clone();
    loop {
        let kids = at.kids();
        match kids.first() {
            Some(callee) if callee.is("navigation_expression") => {
                return callee.kids().last().map_or(at.line(), Nd::line);
            }
            Some(callee) if callee.is("call_expression") && kids.len() == 2 => {
                at = callee.clone();
            }
            _ => return at.line(),
        }
    }
}

/// Only `value` of an annotation from Java takes several values without a name.
fn one_value(args: Vec<Arg>) -> Vec<Arg> {
    let (plain, mut rest): (Vec<Arg>, Vec<Arg>) = args.into_iter().partition(|a| a.name.is_none());
    if plain.len() < 2 {
        rest.splice(0..0, plain);
        return rest;
    }
    let line = plain[0].value.line;
    let all = plain.into_iter().map(|a| a.value).collect();
    let value = Expr::new(line, Ex::List(all));
    rest.insert(0, Arg { name: None, value });
    rest
}

fn first_type(node: &Nd) -> Type {
    node.kids()
        .iter()
        .find(|k| is_type(k.kind()))
        .map(ty)
        .unwrap_or_default()
}

fn generics(node: &Nd) -> Vec<String> {
    node.kid("type_parameters")
        .map(|list| {
            list.kids()
                .iter()
                .filter_map(|p| p.kid("identifier"))
                .map(|n| n.text().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// `get<Articles.Id> { ... }` and `read<Article>(text)`, which the grammar takes
/// for two comparisons.
fn with_type(left: &Expr, right: &Expr, grouped: bool) -> Option<Ex> {
    let Ex::Infix(callee, op, ty) = &*left.ex else {
        return None;
    };
    if !grouped && !matches!(&*right.ex, Ex::Lambda(_)) {
        return None;
    }
    let ty = Type::plain(&ty.dotted().filter(|_| op == "<")?);
    if !ty.simple().starts_with(char::is_uppercase) {
        return None;
    }
    let types = vec![ty];
    let (recv, name) = match &*callee.ex {
        Ex::Name(name) => (None, name.clone()),
        Ex::Member(on, name) => (Some(on.clone()), name.clone()),
        _ => return None,
    };
    let value = right.clone();
    Some(Ex::Call(Call {
        recv,
        name,
        types,
        args: vec![Arg { name: None, value }],
    }))
}

/// Text with the `$name` in it as holes.
fn holes(text: &str, line: u32) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        plain.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let end = rest.find(|c| !is_name(c)).unwrap_or(rest.len());
        if rest.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            if !plain.is_empty() {
                out.push(Piece::Text(std::mem::take(&mut plain)));
            }
            let name = Ex::Name(rest[..end].to_owned());
            out.push(Piece::Hole(Expr::new(line, name)));
        } else {
            plain.push('$');
            plain.push_str(&rest[..end]);
        }
        rest = &rest[end..];
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        out.push(Piece::Text(plain));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_outside_of_classes_get_brackets() {
        let src = "@file:JvmName(\"X\")\n@A\n@B(\"${x(\")\")}\", ')') // @C(1)\nclass D(@E(1) val f: Int) { @G(2) fun h() {} }\n@I.J(\"\"\"@K(\"\"\") fun l() {}\n";
        let want = "@file:JvmName(\"X\")\n@A\n@[B(\"${x(\")\")}\", ')')] // @C(1)\nclass D(@E(1) val f: Int) { @G(2) fun h() {} ;}\n@[I.J(\"\"\"@K(\"\"\")] fun l() {}\n";
        assert_eq!(eased(src), want);
        assert_eq!(eased("val a = \"open\n@B(1)"), "val a = \"open\n@[B(1)]");
        assert_eq!(eased("/* /* */ @A(1) */ @B("), "/* /* */ @A(1) */ @[B(]");
        assert_eq!(
            eased("class A {}\ninterface B { val c: Int\n}\nobject D { class E { fun f() }; }"),
            "class A {}\ninterface B { val c: Int\n}\nobject D { class E { fun f() ;}; }"
        );
        assert_eq!(
            eased("val a = B::class\nfun c() { d }"),
            "val a = B::class\nfun c() { d }"
        );
    }

    #[test]
    fn annotated_classes_behind_others_are_kept() {
        let firsts = [
            "class A",
            "class A { var id: Long? = null }",
            "val a = 1",
            "class A(val b: Int)",
            "enum class A { P, Q }",
            "enum class A(val b: Int) { P(1), Q(2) }",
            "data class A(val b: Int) { companion object { const val C = 1 } }",
            "interface A { fun b(): Int }",
            "@Z object A { fun b() = 1 }",
            "sealed class A { class P : A() }",
            "fun a() { b() }",
        ];
        for first in firsts {
            let src =
                format!("{first}\n@B(X)\n@C(\"/c\")\n@D(X, Y)\nclass E {{ @F(X) fun g() {{}} }}\n");
            let unit = lower(&src, "a.kt").expect("a file");
            let class = unit.classes.iter().find(|c| c.name == "E").expect("E");
            let names: Vec<&str> = class.annos.iter().map(|a| a.name.as_str()).collect();
            assert_eq!(names, ["B", "C", "D"], "{first}");
            assert_eq!(class.methods.len(), 1, "{first}");
            assert_eq!(class.methods[0].annos.len(), 1, "{first}");
        }
    }

    #[test]
    fn names_in_text_and_calls_with_a_type() {
        let src = "val a = \"/{$ID}-\\$b$\"\nval c = get<X.Y> { 1 }\n";
        let unit = lower(src, "a.kt").expect("a file");
        let init = |i: usize| unit.fields[i].init.as_ref().expect("a value").ex.clone();
        let Ex::Str(pieces) = &*init(0) else {
            panic!("text")
        };
        assert!(matches!(&pieces[1], Piece::Hole(e) if e.as_name() == Some("ID")));
        let rest: String = pieces[2..]
            .iter()
            .map(|p| match p {
                Piece::Text(t) => t.as_str(),
                Piece::Hole(_) => "?",
            })
            .collect();
        assert_eq!(rest, "}-$b$");
        let Ex::Call(call) = &*init(1) else {
            panic!("a call")
        };
        assert_eq!(
            (call.name.as_str(), call.types[0].name.as_str()),
            ("get", "X.Y")
        );
    }
}
