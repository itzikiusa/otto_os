//! F# source as the shared program model.
//!
//! A module becomes an object with static members, a record a class, and
//! `x |> f y` the call `f y x`. What the last line of a function works out is
//! what it returns.

use std::rc::Rc;

use super::fs_lex::{words, Kind as Word, Part, Tok};
use super::ir::*;
use super::room::{cut, Level, MAX_WRAPS};

/// Words an expression cannot start or go on with.
const KEYWORDS: &[&str] = &[
    "and",
    "as",
    "begin",
    "class",
    "do",
    "do!",
    "done",
    "downto",
    "elif",
    "else",
    "end",
    "extern",
    "finally",
    "in",
    "inherit",
    "let",
    "let!",
    "and!",
    "member",
    "module",
    "mutable",
    "namespace",
    "of",
    "open",
    "override",
    "abstract",
    "default",
    "static",
    "then",
    "to",
    "type",
    "use",
    "use!",
    "val",
    "when",
    "with",
    "return",
    "return!",
    "yield",
    "yield!",
    "interface",
    "for",
    "while",
    "if",
    "match",
    "match!",
    "try",
    "exception",
];

/// Builders whose block is a list of settings, not steps that run.
const SETTINGS: &[&str] = &[
    "router",
    "pipeline",
    "controller",
    "application",
    "scope",
    "webHost",
    "configuration",
    "saturnApp",
];

/// Return types that say nothing of what a request is answered with.
const HANDLERS: &[&str] = &[
    "HttpHandler",
    "HttpFuncResult",
    "HttpFunc",
    "Task",
    "HttpEndpoint",
    "Endpoint",
    "XmlNode",
    "HttpResponseModifier",
    "Async",
    "Routers",
    "XmlElement",
];

/// Calls that only turn a function into a delegate.
const DELEGATES: &[&str] = &["Action", "Func", "RequestDelegate"];

pub(crate) fn lower(source: &str, rel: &str) -> Unit {
    let mut parser = Parser::new(source, Rc::from(rel));
    parser.source();
    parser.unit
}

/// Resolve `open` against the modules of the repository: a module may be named
/// from inside its namespace, and an `[<AutoOpen>]` one opens by itself.
pub(crate) fn link(units: &mut [Unit]) {
    let modules: Vec<(String, bool)> = units
        .iter()
        .flat_map(|u| u.classes.iter())
        .filter(|c| c.kind == Kind::Object)
        .map(|c| (c.fq.clone(), has_anno(&c.annos, &["AutoOpen"])))
        .collect();
    for unit in units.iter_mut() {
        join_twins(unit);
        let mut added = Vec::new();
        let around: Vec<&str> = {
            let mut at = Some(unit.pkg.as_str()).filter(|p| !p.is_empty());
            let mut out = Vec::new();
            while let Some(p) = at {
                out.push(p);
                at = p.rsplit_once('.').map(|(up, _)| up);
            }
            out
        };
        for import in &unit.imports {
            for up in &around {
                let full = format!("{up}.{}", import.path);
                if modules.iter().any(|(m, _)| *m == full) {
                    added.push(full);
                }
            }
        }
        let paths: Vec<&str> = unit
            .imports
            .iter()
            .map(|i| i.path.as_str())
            .chain(around.iter().copied())
            .collect();
        for (module, _) in modules.iter().filter(|(_, auto)| *auto) {
            let home = module.rsplit_once('.').map_or("", |(up, _)| up);
            if home.is_empty() || paths.contains(&home) {
                added.push(module.clone());
            }
        }
        unit.imports.extend(added.into_iter().map(opened));
    }
}

/// A type and a module of the same name are one to those who use them.
fn join_twins(unit: &mut Unit) {
    let is_module = |c: &Rc<Class>| c.kind == Kind::Object;
    let modules: Vec<Rc<Class>> = unit
        .classes
        .iter()
        .filter(|c| is_module(c))
        .cloned()
        .collect();
    for module in modules {
        let twin = unit
            .classes
            .iter_mut()
            .find(|c| plain_name(&c.fq) == module.fq && !is_module(c));
        let Some(twin) = twin else { continue };
        let twin = Rc::make_mut(twin);
        twin.methods.extend(module.methods.iter().cloned());
        twin.fields.extend(module.fields.iter().cloned());
        unit.classes.retain(|c| !Rc::ptr_eq(c, &module));
    }
}

fn opened(path: String) -> Import {
    Import {
        path,
        alias: None,
        all: true,
    }
}

struct Parser {
    toks: Vec<Tok>,
    i: usize,
    /// A word that starts a line at this column or before it is not part of the
    /// expression being read.
    limit: u32,
    /// Inside an argument, where a member on the next line belongs to the whole
    /// call.
    flat: bool,
    file: Rc<str>,
    /// What the members around here call their object.
    this: Vec<String>,
    unit: Unit,
    /// Modules being read, the innermost last.
    open: Vec<Class>,
}

type Binding = (String, Vec<Param>, Option<Type>, Vec<Stmt>);

fn call(line: u32, recv: Option<Expr>, name: &str, args: Vec<Expr>) -> Expr {
    let args = args.into_iter().map(arg).collect();
    Expr::new(
        line,
        Ex::Call(Call {
            recv,
            name: name.to_owned(),
            types: Vec::new(),
            args,
        }),
    )
}

/// An argument; `name = value` names it.
fn arg(value: Expr) -> Arg {
    if let Ex::Infix(l, op, r) = &*value.ex {
        if let (Some(name), "=") = (l.as_name(), op.as_str()) {
            return Arg {
                name: Some(name.to_owned()),
                value: r.clone(),
            };
        }
    }
    Arg { name: None, value }
}

/// Give a function further arguments.
fn apply(head: Expr, more: Vec<Expr>, line: u32) -> Expr {
    if more.is_empty() {
        return head;
    }
    match &*head.ex {
        Ex::Name(name) => match (name.as_str(), more.as_slice()) {
            ("Some" | "ValueSome" | "Ok" | "box" | "upcast" | "id", [only]) => only.clone(),
            ("ignore", [only]) => only.clone(),
            (name, [only]) if DELEGATES.contains(&name) => only.clone(),
            _ => call(line, None, name, more),
        },
        Ex::Member(on, name) => call(line, Some(on.clone()), name, more),
        Ex::Call(c) => {
            if let (true, true, [only]) = (
                DELEGATES.contains(&c.name.as_str()),
                c.args.is_empty(),
                more.as_slice(),
            ) {
                return only.clone();
            }
            let mut c = c.clone();
            c.args.extend(more.into_iter().map(arg));
            Expr::new(line, Ex::Call(c))
        }
        _ => Expr::new(line, Ex::Invoke(head, more.into_iter().map(arg).collect())),
    }
}

/// The arms of a `match`, whose patterns are not compared.
fn picked(arms: Vec<Vec<Stmt>>) -> Ex {
    let branch = |body| Branch { labels: None, body };
    Ex::Pick(None, arms.into_iter().map(branch).collect())
}

/// Make the last line of a block its result.
fn returning(mut stmts: Vec<Stmt>) -> Vec<Stmt> {
    if !matches!(stmts.last(), Some(Stmt::Expr(_))) {
        return stmts;
    }
    let Some(Stmt::Expr(last)) = stmts.pop() else {
        return stmts;
    };
    let line = last.line;
    let ex = match &*last.ex {
        Ex::Ret(_) | Ex::Throw(_) => {
            stmts.push(Stmt::Expr(last));
            return stmts;
        }
        Ex::If(test, then, other) if !other.is_empty() => Ex::If(
            test.clone(),
            returning(then.clone()),
            returning(other.clone()),
        ),
        Ex::Pick(subject, arms) => Ex::Pick(
            subject.clone(),
            arms.iter()
                .map(|b| Branch {
                    labels: b.labels.clone(),
                    body: returning(b.body.clone()),
                })
                .collect(),
        ),
        Ex::Do(body) => Ex::Do(returning(body.clone())),
        Ex::Try(body, catches) => Ex::Try(
            returning(body.clone()),
            catches.iter().cloned().map(returning).collect(),
        ),
        _ => Ex::Ret(Some(last)),
    };
    stmts.push(Stmt::Expr(Expr::new(line, ex)));
    stmts
}

fn precedence(op: &str) -> Option<(u8, bool)> {
    Some(match op {
        "<-" | ":=" => (1, true),
        "||" => (3, false),
        "&&" => (4, false),
        ":>" | ":?>" | ":?" => (5, false),
        "::" => (8, true),
        "+" | "-" => (9, false),
        "->" | "|" | ":" | "." | "?" | "!" => return None,
        _ => match op.chars().next()? {
            '^' | '@' => (7, true),
            '+' | '-' => (9, false),
            '*' if op == "**" => (11, true),
            '*' | '/' | '%' => (10, false),
            '<' | '>' | '=' | '|' | '&' | '$' | '!' => (6, false),
            '.' => (6, false),
            _ => return None,
        },
    })
}

impl Parser {
    fn new(source: &str, file: Rc<str>) -> Self {
        Self {
            toks: words(source),
            i: 0,
            limit: 0,
            flat: false,
            file: Rc::clone(&file),
            this: Vec::new(),
            unit: Unit {
                file,
                tongue: Tongue::CSharp,
                pkg: String::new(),
                imports: Vec::new(),
                classes: Vec::new(),
                funcs: Vec::new(),
                fields: Vec::new(),
                stmts: Vec::new(),
            },
            open: Vec::new(),
        }
    }

    /// One level further into the code. Where that is too deep, the file ends for
    /// this reader.
    fn level(&mut self) -> Option<Level> {
        let level = Level::enter(self.line());
        if level.is_none() {
            self.toks.truncate(self.i);
        }
        level
    }

    // ---- words ----

    fn raw(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }

    /// The next word, unless it starts a line that is outside.
    fn peek(&self) -> Option<&Tok> {
        self.raw().filter(|t| !t.first || t.col > self.limit)
    }

    /// The next word when it is an operator; one at the start of a line may stand
    /// further left than what it joins.
    fn operator(&self) -> Option<&Tok> {
        self.raw().filter(|t| {
            let width = u32::try_from(t.text.chars().count()).unwrap_or(0) + 1;
            t.kind == Word::Op && (!t.first || t.col + width > self.limit)
        })
    }

    fn sees(&self, text: &str) -> bool {
        self.peek()
            .is_some_and(|t| t.text == text && !matches!(t.kind, Word::Str(_)))
    }

    /// Whether `else`, `with` or `|` comes next, which may stand below the word
    /// they belong to.
    fn sees_below(&self, text: &str) -> bool {
        self.raw().is_some_and(|t| {
            t.text == text && !matches!(t.kind, Word::Str(_)) && (!t.first || t.col >= self.limit)
        })
    }

    fn take(&mut self, text: &str) -> bool {
        let found = self.sees(text);
        self.i += usize::from(found);
        found
    }

    fn line(&self) -> u32 {
        self.raw()
            .or_else(|| self.toks.last())
            .map_or(0, |t| t.line)
    }

    /// The next word when it is a name, not a keyword.
    fn ident(&mut self) -> Option<String> {
        let t = self.peek()?;
        if t.kind != Word::Id || KEYWORDS.contains(&t.text.as_str()) {
            return None;
        }
        let name = t.text.clone();
        self.i += 1;
        Some(name)
    }

    fn within<T>(&mut self, limit: u32, work: impl FnOnce(&mut Self) -> T) -> T {
        let before = std::mem::replace(&mut self.limit, limit);
        let flat = std::mem::replace(&mut self.flat, false);
        let out = work(self);
        self.limit = before;
        self.flat = flat;
        out
    }

    /// The column at which the text of a line before here starts.
    fn line_start(&self, line: u32) -> u32 {
        let before = self.toks[..self.i.min(self.toks.len())].iter().rev();
        let mut on = before
            .skip_while(|t| t.line > line)
            .take_while(|t| t.line == line);
        on.by_ref().last().map_or(0, |t| t.col)
    }

    /// Step over everything up to the end of the current item.
    fn skip_item(&mut self) {
        while self.peek().is_some() {
            self.i += 1;
        }
    }

    // ---- declarations ----

    fn source(&mut self) {
        while let Some(col) = self.raw().map(|t| t.col) {
            let before = self.i;
            self.declaration(col);
            if self.i == before {
                self.i += 1;
            }
        }
        while !self.open.is_empty() {
            self.close();
        }
    }

    /// The module being read. A file without one is a module by its own name.
    fn module(&mut self) -> &mut Class {
        if self.open.is_empty() {
            let base = self.file.rsplit('/').next().unwrap_or("").to_owned();
            let base = base.split('.').next().unwrap_or("").to_owned();
            let mut chars = base.chars();
            let name: String = match chars.next() {
                Some(c) => c.to_uppercase().chain(chars).collect(),
                None => "Program".to_owned(),
            };
            self.enter(&name, Vec::new(), 1);
        }
        let last = self.open.len() - 1;
        &mut self.open[last]
    }

    fn enter(&mut self, name: &str, annos: Vec<Anno>, line: u32) {
        let outer = self.open.last().map(|c| c.fq.clone());
        let class = self.class(name, Kind::Object, annos, line);
        self.open.push(Class { outer, ..class });
    }

    fn class(&self, name: &str, kind: Kind, annos: Vec<Anno>, line: u32) -> Class {
        let around = match self.open.last() {
            Some(outer) => outer.fq.clone(),
            None => self.unit.pkg.clone(),
        };
        Class {
            name: name.to_owned(),
            fq: if around.is_empty() {
                name.to_owned()
            } else {
                format!("{around}.{name}")
            },
            pkg: self.unit.pkg.clone(),
            outer: self.open.last().map(|c| c.fq.clone()),
            kind,
            tongue: Tongue::CSharp,
            generics: Vec::new(),
            parents: Vec::new(),
            super_args: Vec::new(),
            annos,
            mods: vec!["public".to_owned()],
            fields: Vec::new(),
            methods: Vec::new(),
            ctors: Vec::new(),
            inits: Vec::new(),
            items: Vec::new(),
            file: Rc::clone(&self.file),
            line,
            doc: None,
        }
    }

    /// End the innermost module. Its loose statements run when the program does.
    fn close(&mut self) {
        let Some(mut class) = self.open.pop() else {
            return;
        };
        let stmts = std::mem::take(&mut class.inits);
        if !stmts.is_empty() {
            let taken = class.methods.iter().any(|m| m.name == "main");
            let name = if taken { "main'" } else { "main" };
            let func = self.func(name, Vec::new(), stmts, &class, class.line);
            class.methods.push(Rc::new(func));
        }
        self.unit.classes.push(Rc::new(class));
    }

    fn func(&self, name: &str, params: Vec<Param>, body: Vec<Stmt>, on: &Class, line: u32) -> Func {
        Func {
            name: name.to_owned(),
            params,
            ret: None,
            receiver: None,
            generics: Vec::new(),
            body: Some(body),
            annos: Vec::new(),
            mods: vec!["static".to_owned(), "public".to_owned()],
            line,
            doc: None,
            owner: Some(on.fq.clone()),
            file: Rc::clone(&self.file),
            chain: None,
        }
    }

    fn dotted(&mut self) -> String {
        let mut out = String::new();
        while let Some(name) = self.ident() {
            out.push_str(&name);
            if !self.take(".") {
                break;
            }
            out.push('.');
        }
        out
    }

    /// One declaration that starts at `col`.
    fn declaration(&mut self, col: u32) {
        let Some(_level) = self.level() else {
            return;
        };
        let Some(tok) = self.raw().cloned() else {
            return;
        };
        // Attributes may stand on lines of their own.
        self.limit = 0;
        let annos = self.attributes();
        self.limit = col;
        let Some(word) = self.raw().map(|t| t.text.clone()) else {
            return;
        };
        let line = self.line();
        match word.as_str() {
            "namespace" => {
                self.i += 1;
                self.take("rec");
                while !self.open.is_empty() {
                    self.close();
                }
                self.unit.pkg = self.dotted();
            }
            "module" => {
                self.i += 1;
                while ["rec", "private", "internal", "public"]
                    .iter()
                    .any(|w| self.take(w))
                {}
                let path = self.dotted();
                if self.take("=") {
                    let name = last_part(&path).to_owned();
                    self.enter(&name, annos, line);
                    self.declarations(col);
                    self.close();
                } else {
                    // The module of the whole file.
                    let (pkg, name) = path.rsplit_once('.').unwrap_or(("", &path));
                    self.unit.pkg = pkg.to_owned();
                    let name = name.to_owned();
                    self.enter(&name, annos, line);
                }
            }
            "open" => {
                self.i += 1;
                self.take("type");
                let path = self.dotted();
                self.unit.imports.push(opened(path));
                self.skip_item();
            }
            "type" | "and" => {
                self.i += 1;
                let more = self.attributes();
                self.type_declaration(col, [annos, more].concat(), tok.doc.clone());
                self.skip_item();
            }
            "let" => self.top_binding(annos, &tok),
            "exception" => self.skip_item(),
            "do" => {
                self.i += 1;
                let body = self.block();
                self.module().inits.extend(body);
            }
            _ => {
                let stmts = self.item(col);
                self.module().inits.extend(stmts);
            }
        }
    }

    /// The declarations inside a module, further right than it.
    fn declarations(&mut self, outer: u32) {
        let Some(col) = self.raw().map(|t| t.col).filter(|c| *c > outer) else {
            return;
        };
        while self.raw().is_some_and(|t| t.col > outer) {
            let before = self.i;
            self.declaration(col);
            if self.i == before {
                self.i += 1;
            }
        }
    }

    fn top_binding(&mut self, annos: Vec<Anno>, tok: &Tok) {
        self.i += 1;
        self.module();
        for (name, params, ty, body) in self.bindings() {
            let line = tok.line;
            let ty = ty.filter(|t| !HANDLERS.contains(&t.simple()));
            if params.is_empty() {
                let module = self.module();
                module.fields.push(Field {
                    name,
                    ty,
                    init: Some(as_value(body, line)),
                    annos: annos.clone(),
                    mods: vec!["static".to_owned(), "public".to_owned()],
                    line,
                    doc: tok.doc.clone(),
                    param: false,
                    optional: true,
                });
                continue;
            }
            let entry = has_anno(&annos, &["EntryPoint"]);
            let name = if entry { "main".to_owned() } else { name };
            let body = returning(body);
            let func = match self.open.last() {
                Some(on) => self.func(&name, params, body, on, line),
                None => continue,
            };
            self.module().methods.push(Rc::new(Func {
                ret: ty,
                annos: annos.clone(),
                doc: tok.doc.clone(),
                ..func
            }));
        }
        self.skip_item();
    }

    /// `[<HttpGet("{id}"); Authorize>]`, any number of them.
    fn attributes(&mut self) -> Vec<Anno> {
        let mut out = Vec::new();
        while self.take("[<") {
            self.within(0, |p| {
                while !p.take(">]") {
                    let line = p.line();
                    let name = p.dotted();
                    if name.is_empty() {
                        // Something unusual: go on behind it.
                        if p.raw().is_none() {
                            return;
                        }
                        p.i += 1;
                        continue;
                    }
                    // `assembly:` and `return:`
                    if p.take(":") {
                        continue;
                    }
                    let types = p.type_args();
                    let mut args = Vec::new();
                    if p.sees("(") {
                        p.i += 1;
                        args = p.elements(")");
                    }
                    let name = last_part(&name);
                    let name = name.strip_suffix("Attribute").unwrap_or(name);
                    out.push(Anno {
                        name: name.to_owned(),
                        types,
                        args: args.into_iter().map(arg).collect(),
                        line,
                    });
                    p.take(";");
                }
            });
        }
        out
    }

    fn type_declaration(&mut self, col: u32, annos: Vec<Anno>, doc: Option<String>) {
        while ["private", "internal", "public"]
            .iter()
            .any(|w| self.take(w))
        {}
        let line = self.line();
        let name = self.dotted();
        if name.is_empty() {
            return;
        }
        let mut class = self.class(last_part(&name), Kind::Class, annos, line);
        class.doc = doc;
        class.generics = self.type_args().into_iter().map(|t| t.name).collect();
        class.fq = identity(class.fq, class.generics.len());
        while ["private", "internal", "public"]
            .iter()
            .any(|w| self.take(w))
        {}
        let made = self.sees("(");
        if made {
            let params = self.patterns();
            class
                .fields
                .extend(params.iter().filter(|p| p.name != "_").map(|p| Field {
                    name: p.name.clone(),
                    ty: p.ty.clone(),
                    init: None,
                    annos: p.annos.clone(),
                    mods: vec!["private".to_owned()],
                    line,
                    doc: None,
                    param: false,
                    optional: false,
                }));
        }
        if self.take("as") {
            self.this
                .extend(self.toks.get(self.i).map(|t| t.text.clone()));
            self.i += 1;
        }
        if !self.take("=") {
            // An extension of a known type, or a marker.
            return;
        }
        if self.sees("{") {
            class.kind = Kind::Record;
            self.i += 1;
            class.fields = self.record_fields();
            self.unit.classes.push(Rc::new(class));
            return;
        }
        let one_of = self.sees("|")
            || self
                .toks
                .get(self.i + 1)
                .is_some_and(|t| t.text == "|" || t.text == "of");
        if one_of {
            self.union(class);
            return;
        }
        let shape = ["class", "interface", "struct"]
            .iter()
            .any(|w| self.take(w));
        if !(made || shape || self.starts_member()) {
            // Another name for a type.
            return;
        }
        self.members(col, &mut class);
        self.this.clear();
        self.unit.classes.push(Rc::new(class));
    }

    /// Cases with a number make an enumeration; others have no plain JSON form.
    fn union(&mut self, mut class: Class) {
        let mut plain = true;
        while self.raw().is_some() && (self.sees_below("|") || self.peek().is_some()) {
            if self.sees_below("|") {
                self.i += 1;
            }
            let annos = self.attributes();
            let Some(name) = self.ident() else { break };
            let number = self.toks.get(self.i + 1).and_then(|t| match t.kind {
                Word::Int(n) => Some(Expr::new(t.line, Ex::Int(n))),
                _ => None,
            });
            let number = number.filter(|_| self.sees("="));
            plain &= number.is_some();
            class.items.push(EnumItem {
                name,
                args: number.into_iter().map(arg).collect(),
                annos,
            });
            while self.peek().is_some_and(|t| t.text != "|") {
                self.i += 1;
            }
        }
        if plain {
            class.kind = Kind::Enum;
            self.unit.classes.push(Rc::new(class));
        }
    }

    fn record_fields(&mut self) -> Vec<Field> {
        let mut out = Vec::new();
        self.within(0, |p| {
            while p.raw().is_some() && !p.take("}") {
                let doc = p.raw().and_then(|t| t.doc.clone());
                let annos = p.attributes();
                p.take("mutable");
                let line = p.line();
                let Some(name) = p.ident() else {
                    p.i += 1;
                    continue;
                };
                p.take(":");
                let ty = p.ty();
                p.take(";");
                out.push(Field {
                    name,
                    optional: ty.nullable,
                    ty: Some(ty),
                    init: None,
                    annos,
                    mods: vec!["public".to_owned()],
                    line,
                    doc,
                    param: true,
                });
            }
        });
        out
    }

    fn starts_member(&self) -> bool {
        self.raw().is_some_and(|t| {
            matches!(
                t.text.as_str(),
                "inherit"
                    | "member"
                    | "abstract"
                    | "override"
                    | "interface"
                    | "let"
                    | "[<"
                    | "static"
                    | "new"
                    | "val"
                    | "do"
                    | "default"
            )
        })
    }

    /// The members of a class.
    fn members(&mut self, outer: u32, class: &mut Class) {
        let Some(_level) = self.level() else {
            return;
        };
        while let Some(col) = self.raw().filter(|t| t.col > outer).map(|t| t.col) {
            let before = self.i;
            let doc = self.raw().and_then(|t| t.doc.clone());
            self.limit = outer;
            let annos = self.attributes();
            self.limit = col;
            let line = self.line();
            let word = self.raw().map(|t| t.text.clone()).unwrap_or_default();
            match word.as_str() {
                "inherit" => {
                    self.i += 1;
                    let ty = self.ty();
                    if self.sees("(") {
                        self.i += 1;
                        class.super_args = self.elements(")").into_iter().map(arg).collect();
                    }
                    class.parents.push(ty);
                }
                "interface" => {
                    self.i += 1;
                    class.parents.push(self.ty());
                    if self.take("with") {
                        self.members(col, class);
                    }
                }
                "let" => {
                    self.i += 1;
                    for (name, params, ty, body) in self.bindings() {
                        if params.is_empty() {
                            class.fields.push(Field {
                                name,
                                ty,
                                init: Some(as_value(body, line)),
                                annos: Vec::new(),
                                mods: vec!["private".to_owned()],
                                line,
                                doc: None,
                                param: false,
                                optional: true,
                            });
                        } else {
                            let func = self.func(&name, params, returning(body), class, line);
                            let mods = vec!["private".to_owned()];
                            class.methods.push(Rc::new(Func {
                                ret: ty,
                                mods,
                                ..func
                            }));
                        }
                    }
                }
                "member" | "override" | "default" | "static" | "abstract" => {
                    self.limit = outer;
                    self.member(class, (annos, doc), line, col);
                }
                _ => {}
            }
            self.limit = col;
            if self.i == before {
                self.i += 1;
            }
            self.skip_item();
            self.limit = outer;
        }
    }

    fn member(
        &mut self,
        class: &mut Class,
        (annos, doc): (Vec<Anno>, Option<String>),
        line: u32,
        col: u32,
    ) {
        let depth = self.this.len();
        let mut mods = vec!["public".to_owned()];
        let mut value = false;
        while let Some(t) = self.peek() {
            match t.text.as_str() {
                "static" => mods.push("static".to_owned()),
                "private" | "internal" => mods[0] = "private".to_owned(),
                "abstract" => return,
                "val" => value = true,
                "member" | "override" | "default" | "inline" | "public" | "mutable" => {}
                _ => break,
            }
            self.i += 1;
        }
        self.limit = col;
        let Some(mut name) = self.ident() else { return };
        if self.take(".") {
            self.this.push(name);
            name = self.ident().unwrap_or_default();
        }
        self.type_args();
        let mut params = Vec::new();
        let called = self.sees("(");
        while self.peek().is_some_and(|t| t.text != "=" && t.text != ":") {
            let before = self.i;
            params.extend(self.patterns());
            if self.i == before {
                break;
            }
        }
        let ret = self.take(":").then(|| self.ty());
        let ret = ret.filter(|t| !HANDLERS.contains(&t.simple()));
        if value || !called {
            // A property.
            let init = self
                .take("=")
                .then(|| self.block())
                .map(|b| as_value(b, line));
            class.fields.push(Field {
                name,
                ty: ret,
                init,
                annos,
                mods,
                line,
                doc,
                param: false,
                optional: true,
            });
        } else if self.take("=") {
            let body = returning(self.block());
            params.retain(|p| p.name != "_");
            let func = self.func(&name, params, body, class, line);
            class.methods.push(Rc::new(Func {
                ret,
                annos,
                mods,
                doc,
                ..func
            }));
        }
        self.this.truncate(depth);
    }

    // ---- types ----

    fn type_args(&mut self) -> Vec<Type> {
        let here = self
            .peek()
            .is_some_and(|t| t.text == "<" && t.kind == Word::Op);
        if !here {
            return Vec::new();
        }
        let before = self.i;
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let ty = self.ty();
            if ty.name.is_empty() {
                break;
            }
            out.push(ty);
            if !self.take(",") {
                break;
            }
        }
        if !self.take_close() {
            self.i = before;
            return Vec::new();
        }
        out
    }

    /// Take one `>`, also from a word such as `>>` that closes two lists.
    fn take_close(&mut self) -> bool {
        let i = self.i;
        let Some(tok) = self.toks.get_mut(i).filter(|t| t.kind == Word::Op) else {
            // `[<Produces<Order>]` was read as the end of the attribute.
            return false;
        };
        match tok.text.strip_prefix('>') {
            Some("") => self.i += 1,
            Some(rest) => tok.text = rest.to_owned(),
            None => return false,
        }
        true
    }

    fn ty(&mut self) -> Type {
        let Some(_level) = self.level() else {
            return Type::default();
        };
        let left = self.product();
        if self.take("->") {
            let right = self.ty();
            return Type::of("fn", vec![left, right]);
        }
        left
    }

    fn product(&mut self) -> Type {
        let first = self.postfix_type();
        if !self.sees("*") {
            return first;
        }
        let mut parts = vec![first];
        while self.take("*") {
            parts.push(self.postfix_type());
        }
        Type::of("Tuple", parts)
    }

    fn postfix_type(&mut self) -> Type {
        let mut ty = if self.take("(") {
            let inner = self.ty();
            self.take(")");
            inner
        } else if self.sees("{|") {
            while self.raw().is_some() && !self.take("|}") {
                self.i += 1;
            }
            Type::plain("AnonymousRecord")
        } else {
            self.take("#");
            let name = self.dotted();
            if name.is_empty() {
                return Type::default();
            }
            let args = self.type_args();
            named_type(&name, args)
        };
        let mut wraps = 0;
        loop {
            wraps += 1;
            if wraps > MAX_WRAPS {
                cut(self.line());
                ty = Type::default();
                wraps = 0;
            }
            let word = self.peek().map(|t| t.text.clone()).unwrap_or_default();
            ty = match word.as_str() {
                "list" | "seq" | "array" | "ResizeArray" => Type::array(ty),
                "option" | "voption" => Type {
                    nullable: true,
                    ..ty
                },
                "null" | "|" => return ty,
                "[" if self.toks.get(self.i + 1).is_some_and(|t| t.text == "]") => {
                    self.i += 1;
                    Type::array(ty)
                }
                "set" => Type::array(ty),
                _ => return ty,
            };
            self.i += 1;
        }
    }

    // ---- patterns ----

    /// One pattern of a parameter list, with tuples taken apart.
    fn patterns(&mut self) -> Vec<Param> {
        let Some(_level) = self.level() else {
            return Vec::new();
        };
        let annos = self.attributes();
        let Some(tok) = self.peek().cloned() else {
            return Vec::new();
        };
        let named = |name: &str| Param {
            name: name.to_owned(),
            annos: annos.clone(),
            ..Param::default()
        };
        if tok.text == "?" && tok.kind == Word::Op {
            self.i += 1;
            let mut list = self.patterns();
            for p in &mut list {
                p.default = Some(Expr::new(tok.line, Ex::Null));
            }
            return list;
        }
        if tok.text == "(" {
            self.i += 1;
            if self.take(")") {
                return vec![named("_")];
            }
            let mut out = Vec::new();
            self.within(0, |p| loop {
                let before = p.i;
                out.extend(p.patterns());
                if p.take(":") {
                    let ty = p.ty();
                    if let Some(last) = out.last_mut() {
                        last.ty = Some(ty);
                    }
                }
                if p.take(")") || p.raw().is_none() {
                    break;
                }
                if !p.take(",") && p.i == before {
                    p.i += 1;
                }
            });
            for p in &mut out {
                if p.annos.is_empty() {
                    p.annos.clone_from(&annos);
                }
            }
            return out;
        }
        if tok.text == "struct" {
            self.i += 1;
            return self.patterns();
        }
        if tok.text == "{" || tok.text == "[" {
            self.closed();
            return vec![named("_")];
        }
        if tok.kind == Word::Id && !KEYWORDS.contains(&tok.text.as_str()) {
            self.i += 1;
            return vec![named(&tok.text)];
        }
        if tok.kind != Word::Op && tok.kind != Word::Mark {
            self.i += 1;
            return vec![named("_")];
        }
        Vec::new()
    }

    /// Step over a bracket and all it holds.
    fn closed(&mut self) {
        let mut depth = 0;
        while let Some(t) = self.raw() {
            match t.text.as_str() {
                "(" | "[" | "{" | "[|" | "{|" => depth += 1,
                ")" | "]" | "}" | "|]" | "|}" => depth -= 1,
                _ => {}
            }
            self.i += 1;
            if depth <= 0 {
                break;
            }
        }
    }

    /// The pattern of a `match` arm: the names it gives, and whether each stands
    /// for the matched value itself.
    fn arm_pattern(&mut self) -> Vec<(String, bool, Option<Type>)> {
        let mut out = Vec::new();
        let begin = self.i;
        let mut depth = 0;
        while let Some(t) = self.raw().cloned() {
            match t.text.as_str() {
                "->" | "when" if depth == 0 => break,
                "(" | "[" | "{" | "[|" | "{|" => depth += 1,
                ")" | "]" | "}" | "|]" | "|}" => depth -= 1,
                ":?" => {
                    self.i += 1;
                    let ty = self.ty();
                    if self.take("as") {
                        out.extend(self.ident().map(|n| (n, false, Some(ty))));
                    }
                    continue;
                }
                _ => {}
            }
            let before = self
                .i
                .checked_sub(1)
                .filter(|b| *b >= begin)
                .map(|b| &self.toks[b]);
            let small = t.kind == Word::Id && t.text.starts_with(|c: char| c.is_lowercase());
            let member = before.is_some_and(|b| b.text == ".");
            let literal = matches!(t.text.as_str(), "true" | "false" | "null" | "as");
            if small && !member && !literal {
                let whole = match before {
                    None => true,
                    Some(b) => {
                        matches!(b.text.as_str(), "Some" | "ValueSome" | "Ok")
                            && self.i == begin + 1
                    }
                };
                out.push((t.text.clone(), whole, None));
            }
            self.i += 1;
        }
        out
    }

    // ---- bindings and blocks ----

    /// What follows `let`: one binding, and more joined by `and`.
    fn bindings(&mut self) -> Vec<Binding> {
        let mut out = Vec::new();
        loop {
            let words = ["rec", "mutable", "inline", "private", "internal", "public"];
            while words.iter().any(|w| self.take(w)) {}
            self.attributes();
            out.extend(self.binding());
            if !(self.sees_below("and") || self.sees_below("and!")) {
                break;
            }
            self.i += 1;
        }
        out
    }

    fn binding(&mut self) -> Vec<Binding> {
        let whole = self.sees("(");
        let mut names = self.patterns();
        if names.is_empty() {
            return Vec::new();
        }
        // `let a, b = pair`
        let mut several = whole && names.len() > 1;
        while self.take(",") {
            names.extend(self.patterns());
            several = true;
        }
        let mut params = Vec::new();
        if !several && !whole {
            self.type_args();
            while self.peek().is_some_and(|t| t.text != "=" && t.text != ":") {
                let before = self.i;
                params.extend(self.patterns());
                if self.i == before {
                    break;
                }
            }
        }
        let ty = self.take(":").then(|| self.ty());
        if !self.take("=") {
            return Vec::new();
        }
        let body = self.block();
        if several {
            let line = self.line();
            let value = as_value(body, line);
            return names
                .into_iter()
                .enumerate()
                .map(|(i, p)| {
                    let at = i64::try_from(i).unwrap_or(0);
                    let index = Expr::new(line, Ex::Int(at));
                    let part = Expr::new(line, Ex::Index(value.clone(), vec![index]));
                    (p.name, Vec::new(), p.ty, vec![Stmt::Expr(part)])
                })
                .collect();
        }
        let first = names.swap_remove(0);
        vec![(first.name, params, ty.or(first.ty), body)]
    }

    /// The items of a block: all that start at the column of the first one.
    fn block(&mut self) -> Vec<Stmt> {
        self.sequence(true)
    }

    /// The items of a block. Inside a record a semicolon ends the value.
    fn sequence(&mut self, joined: bool) -> Vec<Stmt> {
        let Some(_level) = self.level() else {
            return Vec::new();
        };
        let Some(col) = self.peek().map(|t| t.col) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        loop {
            let before = self.i;
            out.extend(self.item(col));
            if !joined && self.raw().is_some_and(|t| t.text == ";") {
                break;
            }
            // `a; b` on one line.
            while self
                .raw()
                .is_some_and(|t| t.text == ";" && !t.first && t.kind == Word::Mark)
            {
                self.i += 1;
            }
            let more = self.raw().is_some_and(|t| {
                let inside = !t.first || t.col > self.limit;
                inside && t.col >= col && !is_end(t)
            });
            if !more || self.i == before {
                break;
            }
        }
        out
    }

    /// One item of a block, whose further lines are right of `col`.
    fn item(&mut self, col: u32) -> Vec<Stmt> {
        let Some(_level) = self.level() else {
            return Vec::new();
        };
        let before = std::mem::replace(&mut self.limit, col);
        let flat = std::mem::replace(&mut self.flat, false);
        // The word that starts the item is at the limit itself.
        let first = self.i;
        let was = self
            .toks
            .get_mut(first)
            .map(|t| std::mem::replace(&mut t.first, false));
        let out = self.statement();
        if let (Some(was), Some(t)) = (was, self.toks.get_mut(first)) {
            t.first = was;
        }
        self.limit = before;
        self.flat = flat;
        out
    }

    fn statement(&mut self) -> Vec<Stmt> {
        let Some(tok) = self.peek().cloned() else {
            return Vec::new();
        };
        let line = tok.line;
        if tok.kind != Word::Id {
            return self.expr(0).map(Stmt::Expr).into_iter().collect();
        }
        match tok.text.as_str() {
            "let" | "let!" | "use" | "use!" => {
                self.i += 1;
                let found = self.bindings();
                // `let x = 1 in x`
                self.take("in");
                found.into_iter().map(|b| self.local(b, line)).collect()
            }
            "do" | "do!" => {
                self.i += 1;
                self.block()
            }
            "return" | "return!" => {
                self.i += 1;
                let value = as_value(self.block(), line);
                returning(vec![Stmt::Expr(value)])
            }
            "yield" | "yield!" => {
                self.i += 1;
                self.expr(0).map(Stmt::Expr).into_iter().collect()
            }
            "for" => {
                self.i += 1;
                let name = self
                    .patterns()
                    .into_iter()
                    .next()
                    .map_or(String::new(), |p| p.name);
                let over = if self.take("in") || self.take("=") {
                    self.expr(0)
                } else {
                    None
                };
                while self
                    .peek()
                    .is_some_and(|t| t.text != "do" && t.text != "->")
                {
                    self.i += 1;
                }
                self.i += usize::from(self.peek().is_some());
                let body = self.block();
                let over = over.unwrap_or_else(|| Expr::new(line, Ex::Null));
                vec![Stmt::For(name, None, over, body)]
            }
            "while" => {
                self.i += 1;
                let test = self.expr(0);
                self.take("do");
                let mut body: Vec<Stmt> = test.map(Stmt::Expr).into_iter().collect();
                body.extend(self.block());
                vec![Stmt::Loop(body)]
            }
            _ => self.expr(0).map(Stmt::Expr).into_iter().collect(),
        }
    }

    fn local(&self, (name, params, ty, body): Binding, line: u32) -> Stmt {
        let ty = ty.filter(|t| !HANDLERS.contains(&t.simple()));
        if params.is_empty() {
            return Stmt::Let {
                name,
                ty,
                value: Some(as_value(body, line)),
            };
        }
        // Kept as a value, so that it can be handed on with some arguments.
        let lambda = Lambda {
            params,
            body: returning(body),
            line,
            annos: Vec::new(),
        };
        Stmt::Let {
            name,
            ty: None,
            value: Some(Expr::new(line, Ex::Lambda(Rc::new(lambda)))),
        }
    }

    // ---- expressions ----

    fn expr(&mut self, least: u8) -> Option<Expr> {
        let _level = self.level()?;
        let mut left = self.application()?;
        while let Some(tok) = self.operator().cloned() {
            let Some((level, right)) = precedence(&tok.text) else {
                break;
            };
            if level < least {
                break;
            }
            self.i += 1;
            if matches!(tok.text.as_str(), ":>" | ":?>" | ":?") {
                let ty = self.ty();
                if tok.text == ":?>" {
                    left = Expr::new(tok.line, Ex::Cast(left, ty));
                }
                continue;
            }
            let next = if right { level } else { level + 1 };
            let Some(other) = self.expr(next) else { break };
            left = joined(tok.line, left, &tok.text, other);
        }
        // Tuples without brackets bind weakest.
        if least == 0 && self.sees(",") {
            let line = left.line;
            let mut list = vec![left];
            while self.take(",") {
                list.extend(self.expr(1));
            }
            return Some(Expr::new(line, Ex::List(list)));
        }
        Some(left)
    }

    /// A function and its arguments, or a single value.
    fn application(&mut self) -> Option<Expr> {
        let line = self.line();
        let (mut head, _) = self.value()?;
        let mut args: Vec<Expr> = Vec::new();
        while let Some(tok) = self.peek() {
            let dot = tok.text == "." && tok.kind == Word::Op;
            if dot && !tok.glued {
                // `.UseRouting()` on a line of its own goes on with all of it.
                head = apply(head, std::mem::take(&mut args), line);
                let before = self.i;
                head = self.postfix(head);
                if self.i == before {
                    break;
                }
                continue;
            }
            if tok.text == "{" && self.is_builder(&head) {
                head = self.builder(apply(head, std::mem::take(&mut args), line), line);
                continue;
            }
            if !self.starts_value() {
                break;
            }
            let flat = std::mem::replace(&mut self.flat, true);
            let given = self.value();
            self.flat = flat;
            let Some((value, tuple)) = given else { break };
            match (&*value.ex, tuple) {
                (Ex::List(parts), true) => args.extend(parts.iter().cloned()),
                _ => args.push(value),
            }
        }
        Some(apply(head, args, line))
    }

    /// Whether the next word can start an argument.
    fn starts_value(&self) -> bool {
        let Some(tok) = self.peek() else { return false };
        match &tok.kind {
            Word::Str(_) | Word::Int(_) | Word::Float => true,
            Word::Id => !KEYWORDS.contains(&tok.text.as_str()),
            Word::Mark => matches!(tok.text.as_str(), "(" | "[" | "{" | "[|" | "{|"),
            Word::Op => {
                let next_glued = self.toks.get(self.i + 1).is_some_and(|t| t.glued);
                matches!(tok.text.as_str(), "-" | "!" | "&" | "%" | "~") && !tok.glued && next_glued
            }
        }
    }

    /// Whether the braces that follow are the block of a builder, not a record.
    fn is_builder(&self, head: &Expr) -> bool {
        let Some(name) = head
            .tail()
            .or_else(|| head.as_call().map(|c| c.name.as_str()))
        else {
            return false;
        };
        if !name.starts_with(char::is_lowercase) {
            return false;
        }
        let word = |n: usize| self.toks.get(self.i + n).map_or("", |t| t.text.as_str());
        let known = SETTINGS.contains(&name);
        // `{ Name = x }`, `{ order with Name = x }`, `{ }`
        let mut n = 2;
        while word(n) == "." {
            n += 2;
        }
        known || !(matches!(word(n), "=" | "with") && word(1) != "let" || word(1) == "}")
    }

    /// `task { ... }` runs its steps, `router { ... }` hands them to the library.
    fn builder(&mut self, head: Expr, line: u32) -> Expr {
        self.i += 1;
        let body = self.within(0, |p| {
            let mut out = Vec::new();
            while p.raw().is_some() && !p.take("}") {
                let before = p.i;
                out.extend(p.block());
                if p.i == before {
                    p.i += 1;
                }
            }
            out
        });
        let name = head
            .tail()
            .or_else(|| head.as_call().map(|c| c.name.as_str()));
        let name = name.unwrap_or("").to_owned();
        if name == "seq" {
            let items = body.into_iter().filter_map(|s| match s {
                Stmt::Expr(e) => Some(e),
                _ => None,
            });
            return Expr::new(line, Ex::List(items.collect()));
        }
        let settings = SETTINGS.contains(&name.as_str());
        let lambda = Lambda {
            params: Vec::new(),
            body: if settings {
                body.into_iter().map(setting).collect()
            } else {
                returning(body)
            },
            line,
            annos: Vec::new(),
        };
        let lambda = Expr::new(line, Ex::Lambda(Rc::new(lambda)));
        if settings {
            return apply(head, vec![lambda], line);
        }
        Expr::new(line, Ex::Invoke(lambda, Vec::new()))
    }

    /// A value with all that is fixed to it, and whether it is a tuple in brackets.
    fn value(&mut self) -> Option<(Expr, bool)> {
        let _level = self.level()?;
        let tok = self.peek()?.clone();
        let line = tok.line;
        let at = |ex: Ex| Expr::new(line, ex);
        self.i += 1;
        let ex = match &tok.kind {
            Word::Int(n) => at(Ex::Int(*n)),
            Word::Float => at(Ex::Float),
            Word::Str(parts) => at(Ex::Str(parts.iter().map(|p| self.piece(p, line)).collect())),
            Word::Op => match tok.text.as_str() {
                // `-1`, `!cell`, `&value`
                "-" | "!" | "&" | "%" | "~" | "+" | "~~" | "&&" => self.value()?.0,
                _ => {
                    self.i -= 1;
                    return None;
                }
            },
            Word::Mark => match tok.text.as_str() {
                "(" => return self.bracket(line),
                "[" => at(Ex::List(self.elements("]"))),
                "[|" => at(Ex::List(self.elements("|]"))),
                "{" => self.record("}", line),
                "{|" => self.record("|}", line),
                _ => {
                    self.i -= 1;
                    return None;
                }
            },
            Word::Id => match self.word(&tok) {
                Some(e) => e,
                None => {
                    self.i -= 1;
                    return None;
                }
            },
        };
        Some((self.postfix(ex), false))
    }

    fn piece(&self, part: &Part, line: u32) -> Piece {
        match part {
            Part::Text(t) => Piece::Text(t.clone()),
            Part::Code(code) => {
                // A format after a colon is not code.
                let code = code.split(':').next().unwrap_or(code);
                let mut inner = Parser::new(code, Rc::clone(&self.file));
                inner.this.clone_from(&self.this);
                let value = inner.expr(0);
                Piece::Hole(value.unwrap_or_else(|| Expr::new(line, Ex::Null)))
            }
        }
    }

    /// An expression that starts with a word, already stepped over.
    fn word(&mut self, tok: &Tok) -> Option<Expr> {
        let line = tok.line;
        let at = |ex: Ex| Expr::new(line, ex);
        Some(match tok.text.as_str() {
            "true" => at(Ex::Bool(true)),
            "false" => at(Ex::Bool(false)),
            "null" | "None" | "ValueNone" => at(Ex::Null),
            "fun" => {
                let mut params = Vec::new();
                while self.raw().is_some() && !self.take("->") {
                    let before = self.i;
                    params.extend(self.patterns());
                    if self.i == before {
                        self.i += 1;
                    }
                }
                // The body may start left of the word `fun`, but not left of its line.
                let floor = self.line_start(line);
                let left = |t: &Tok| t.first && t.col <= self.limit && t.col > floor;
                let body = if self.raw().is_some_and(left) {
                    let before = std::mem::replace(&mut self.limit, floor);
                    let body = self.block();
                    self.limit = before;
                    body
                } else {
                    self.block()
                };
                let body = returning(body);
                at(Ex::Lambda(Rc::new(Lambda {
                    params,
                    body,
                    line,
                    annos: Vec::new(),
                })))
            }
            "function" => {
                let subject = at(Ex::Name("$it".to_owned()));
                let arms = self.arms(&subject);
                let body = vec![Stmt::Expr(at(picked(arms)))];
                at(Ex::Lambda(Rc::new(Lambda {
                    params: vec![Param {
                        name: "$it".to_owned(),
                        ..Param::default()
                    }],
                    body: returning(body),
                    line,
                    annos: Vec::new(),
                })))
            }
            "if" => self.choice(line),
            "match" | "match!" => {
                let subject = self.expr(0).unwrap_or_else(|| at(Ex::Null));
                if self.sees_below("with") {
                    self.i += 1;
                }
                let value = Stmt::Let {
                    name: "$it".to_owned(),
                    ty: None,
                    value: Some(subject),
                };
                let arms = self.arms(&at(Ex::Name("$it".to_owned())));
                at(Ex::Do(vec![value, Stmt::Expr(at(picked(arms)))]))
            }
            "try" => {
                let body = self.block();
                let mut catches = Vec::new();
                if self.sees_below("with") {
                    self.i += 1;
                    catches = self.arms(&at(Ex::Null));
                } else if self.sees_below("finally") {
                    self.i += 1;
                    self.block();
                }
                at(Ex::Try(body, catches))
            }
            "typeof" => at(Ex::TypeOf(self.type_args().into_iter().next()?)),
            "new" => {
                let ty = self.ty();
                self.made(ty, line)
            }
            "lazy" | "upcast" | "downcast" | "assert" => self.application()?,
            "failwith" | "failwithf" | "raise" | "invalidOp" | "invalidArg" | "reraise" => {
                let given = self.starts_value().then(|| self.value()).flatten();
                while self.starts_value() {
                    self.value();
                }
                let own = given.map(|(e, _)| e).filter(|_| tok.text == "raise");
                let plain = || call(line, None, "Exception", Vec::new());
                at(Ex::Throw(own.unwrap_or_else(plain)))
            }
            "_" if self.raw().is_some_and(|t| t.text == "." && t.glued) => {
                let it = self.postfix(at(Ex::Name("it".to_owned())));
                at(Ex::Lambda(Rc::new(Lambda {
                    params: vec![Param {
                        name: "it".to_owned(),
                        ..Param::default()
                    }],
                    body: vec![Stmt::Expr(at(Ex::Ret(Some(it))))],
                    line,
                    annos: Vec::new(),
                })))
            }
            word if KEYWORDS.contains(&word) => return None,
            word if self.this.iter().any(|t| t == word) => at(Ex::This),
            word => at(Ex::Name(word.to_owned())),
        })
    }

    fn made(&mut self, ty: Type, line: u32) -> Expr {
        let mut args = Vec::new();
        if self.sees("(") {
            self.i += 1;
            args = self.elements(")");
        }
        Expr::new(
            line,
            Ex::New(New {
                ty,
                args: args.into_iter().map(arg).collect(),
                init: Vec::new(),
                items: Vec::new(),
                body: None,
            }),
        )
    }

    /// The rest of an `if`.
    fn choice(&mut self, line: u32) -> Expr {
        let Some(_level) = self.level() else {
            return Expr::unknown(line);
        };
        let test = self.expr(0).unwrap_or_else(|| Expr::new(line, Ex::Null));
        if self.sees_below("then") {
            self.i += 1;
        }
        let then = self.block();
        let mut other = Vec::new();
        if self.sees_below("elif") {
            let line = self.line();
            self.i += 1;
            other.push(Stmt::Expr(self.choice(line)));
        } else if self.sees_below("else") {
            self.i += 1;
            other = self.block();
        }
        Expr::new(line, Ex::If(test, then, other))
    }

    /// The arms of a `match`, each with the names its pattern gives.
    fn arms(&mut self, subject: &Expr) -> Vec<Vec<Stmt>> {
        let mut out = Vec::new();
        let mut start = true;
        while self.sees_below("|") || (start && self.peek().is_some()) {
            start = false;
            let col = self.raw().map_or(0, |t| t.col);
            if self.raw().is_some_and(|t| t.text == "|") {
                self.i += 1;
            }
            let begin = self.i;
            let names = self.arm_pattern();
            if self.raw().is_some_and(|t| t.text == "when") {
                self.i += 1;
                self.within(0, |p| p.expr(1));
            }
            if self.raw().is_some_and(|t| t.text == "->") {
                self.i += 1;
            }
            let mut body: Vec<Stmt> = names
                .into_iter()
                .map(|(name, whole, ty)| Stmt::Let {
                    name,
                    ty,
                    value: whole.then(|| subject.clone()),
                })
                .collect();
            // The body may stand left of the arrow, but not of the bar.
            body.extend(self.within(col, Self::block));
            out.push(body);
            if self.i == begin {
                break;
            }
        }
        out
    }

    /// What follows an opening round bracket.
    fn bracket(&mut self, line: u32) -> Option<(Expr, bool)> {
        if self.raw().is_some_and(|t| t.text == ")") {
            self.i += 1;
            return Some((self.postfix(Expr::new(line, Ex::Null)), false));
        }
        // `(>=>)`
        let section = self.raw().is_some_and(|t| t.kind == Word::Op)
            && self.toks.get(self.i + 1).is_some_and(|t| t.text == ")");
        if section {
            let name = self.raw().map(|t| t.text.clone()).unwrap_or_default();
            self.i += 2;
            return Some((Expr::new(line, Ex::Name(name)), false));
        }
        let mut body = self.within(0, |p| {
            let mut out = Vec::new();
            while p.raw().is_some_and(|t| t.text != ")" && t.text != ":") {
                let before = p.i;
                out.extend(p.block());
                if p.i == before {
                    p.i += 1;
                }
            }
            if p.take(":") {
                let ty = p.ty();
                let value = as_value(std::mem::take(&mut out), line);
                let ty_known = !ty.name.is_empty() && !HANDLERS.contains(&ty.simple());
                out.push(Stmt::Expr(if ty_known {
                    Expr::new(line, Ex::Cast(value, ty))
                } else {
                    value
                }));
            }
            p.take(")");
            out
        });
        let single = body.len() == 1;
        let tuple = single
            && matches!(&body[0], Stmt::Expr(e) if matches!(&*e.ex, Ex::List(_)))
            && self.was_tuple();
        let value = as_value(std::mem::take(&mut body), line);
        Some((self.postfix(value), tuple))
    }

    /// Whether the bracket that was just closed had a comma directly inside.
    fn was_tuple(&self) -> bool {
        let mut depth = 0;
        let mut i = self.i;
        while i > 0 {
            i -= 1;
            match self.toks[i].text.as_str() {
                ")" | "]" | "}" | "|]" | "|}" => depth += 1,
                "(" | "[" | "{" | "[|" | "{|" => {
                    depth -= 1;
                    if depth == 0 {
                        return false;
                    }
                }
                "," if depth == 1 => return true,
                _ => {}
            }
        }
        false
    }

    /// Values up to a closing bracket, each on its own line or behind a comma or
    /// semicolon.
    fn elements(&mut self, close: &str) -> Vec<Expr> {
        let commas = close == ")";
        self.within(0, |p| {
            let mut out = Vec::new();
            while p.raw().is_some() && !p.take(close) {
                if p.take(";") || (commas && p.take(",")) {
                    continue;
                }
                let before = p.i;
                let col = p.raw().map_or(0, |t| t.col);
                if commas {
                    out.extend(p.expr(1));
                } else {
                    for stmt in p.item(col) {
                        out.extend(element(stmt));
                    }
                }
                if p.i == before {
                    p.i += 1;
                }
            }
            out
        })
    }

    /// `{ Name = x; Age = 1 }`, or `{ order with Name = x }`, which is another
    /// `order`.
    fn record(&mut self, close: &str, line: u32) -> Expr {
        let mut fields = Vec::new();
        let mut copy = None;
        self.within(0, |p| {
            while p.raw().is_some() && !p.take(close) {
                let before = p.i;
                let col = p.raw().map_or(0, |t| t.col);
                let name = p.dotted();
                if !name.is_empty() && p.take("=") {
                    let value = p.within(col, |p| as_value(p.sequence(false), line));
                    fields.push((last_part(&name).to_owned(), value));
                } else if !name.is_empty() && p.take("with") {
                    copy = Some(name);
                } else {
                    p.i = before + 1;
                }
                p.take(";");
            }
        });
        match copy {
            Some(name) => {
                let mut parts = name.split('.');
                let first = Expr::new(line, Ex::Name(parts.next().unwrap_or("").to_owned()));
                parts.fold(first, |on, name| {
                    Expr::new(line, Ex::Member(on, name.to_owned()))
                })
            }
            None => Expr::new(line, Ex::Object(fields)),
        }
    }

    /// Members, calls and indexes fixed to a value.
    fn postfix(&mut self, mut on: Expr) -> Expr {
        while let Some(tok) = self.peek().cloned() {
            let line = tok.line;
            match (tok.text.as_str(), &tok.kind) {
                (".", Word::Op) if tok.glued || (tok.first && !self.flat) => {
                    let Some(next) = self.toks.get(self.i + 1).cloned() else {
                        break;
                    };
                    self.i += 1;
                    if next.text == "[" {
                        self.i += 1;
                        on = Expr::new(line, Ex::Index(on, self.elements("]")));
                    } else if next.kind == Word::Id {
                        self.i += 1;
                        on = Expr::new(line, Ex::Member(on, next.text));
                    } else {
                        break;
                    }
                }
                // `form?name`
                ("?", Word::Op) if tok.glued => {
                    let Some(next) = self.toks.get(self.i + 1).filter(|t| t.kind == Word::Id)
                    else {
                        break;
                    };
                    let name = next.text.clone();
                    self.i += 2;
                    on = Expr::new(line, Ex::Member(on, name));
                }
                ("<", Word::Op) if tok.glued && on.tail().is_some() => {
                    let types = self.type_args();
                    if types.is_empty() {
                        break;
                    }
                    let delegate = on.as_name().is_some_and(|n| DELEGATES.contains(&n));
                    let given =
                        if !delegate && self.sees("(") && self.raw().is_some_and(|t| t.glued) {
                            self.i += 1;
                            self.elements(")")
                        } else {
                            Vec::new()
                        };
                    let mut made = match &*on.ex {
                        Ex::Name(name) => call_of(None, name, given),
                        Ex::Member(target, name) => call_of(Some(target.clone()), name, given),
                        _ => break,
                    };
                    made.types = types;
                    on = Expr::new(line, Ex::Call(made));
                }
                ("(", Word::Mark) if tok.glued && !tok.first => {
                    self.i += 1;
                    let given = self.elements(")");
                    let unit = given.is_empty()
                        && on
                            .as_name()
                            .is_some_and(|n| n.starts_with(char::is_lowercase));
                    let given = if unit {
                        vec![Expr::new(line, Ex::Null)]
                    } else {
                        given
                    };
                    on = match &*on.ex {
                        Ex::Name(name) if DELEGATES.contains(&name.as_str()) => {
                            apply(on, given, line)
                        }
                        Ex::Name(name) => Expr::new(line, Ex::Call(call_of(None, name, given))),
                        Ex::Member(target, name) => {
                            Expr::new(line, Ex::Call(call_of(Some(target.clone()), name, given)))
                        }
                        _ => apply(on, given, line),
                    };
                }
                ("[", Word::Mark) if tok.glued && !tok.first => {
                    self.i += 1;
                    on = Expr::new(line, Ex::Index(on, self.elements("]")));
                }
                _ => break,
            }
        }
        on
    }
}

/// A word of a block such as `router { get "/" home }`. The `@` tells it from
/// functions with the same name.
fn setting(stmt: Stmt) -> Stmt {
    match &stmt {
        Stmt::Expr(e) => match &*e.ex {
            Ex::Call(c) if c.recv.is_none() => {
                let mut c = c.clone();
                c.name.insert(0, '@');
                Stmt::Expr(Expr::new(e.line, Ex::Call(c)))
            }
            _ => stmt,
        },
        _ => stmt,
    }
}

fn call_of(recv: Option<Expr>, name: &str, args: Vec<Expr>) -> Call {
    Call {
        recv,
        name: name.to_owned(),
        types: Vec::new(),
        args: args.into_iter().map(arg).collect(),
    }
}

/// One element of a list; steps that only prepare others have none.
fn element(stmt: Stmt) -> Option<Expr> {
    match stmt {
        Stmt::Expr(e) => Some(e),
        // `for x in list do yield ...` gives as many as the list has.
        Stmt::For(name, _, over, body) => {
            let line = over.line;
            let lambda = Lambda {
                params: vec![Param {
                    name,
                    ..Param::default()
                }],
                body: returning(body),
                line,
                annos: Vec::new(),
            };
            let lambda = Expr::new(line, Ex::Lambda(Rc::new(lambda)));
            Some(call(
                line,
                Some(Expr::new(line, Ex::Name("List".to_owned()))),
                "map",
                vec![lambda, over],
            ))
        }
        _ => None,
    }
}

/// A block as one value.
fn as_value(mut body: Vec<Stmt>, line: u32) -> Expr {
    if body.len() == 1 && matches!(body[0], Stmt::Expr(_)) {
        if let Some(Stmt::Expr(e)) = body.pop() {
            return e;
        }
    }
    if body.is_empty() {
        return Expr::new(line, Ex::Null);
    }
    Expr::new(line, Ex::Do(body))
}

fn is_end(t: &Tok) -> bool {
    t.kind == Word::Mark && matches!(t.text.as_str(), ")" | "]" | "}" | "|]" | "|}" | "," | ">]")
        || t.kind == Word::Id
            && matches!(
                t.text.as_str(),
                "then" | "else" | "elif" | "with" | "done" | "do" | "finally"
            )
        || t.kind == Word::Op && matches!(t.text.as_str(), "|" | "->" | ":")
}

/// Two values and the operator between them; pipes become calls.
fn joined(line: u32, left: Expr, op: &str, right: Expr) -> Expr {
    match op {
        "|>" => apply(right, vec![left], line),
        "<|" => apply(left, vec![right], line),
        "<-" | ":=" => Expr::new(line, Ex::Assign(left, "=".to_owned(), right)),
        // Lists put together.
        "@" => Expr::new(line, Ex::Infix(left, "+".to_owned(), right)),
        // `g << f` is `f >> g`.
        "<<" => Expr::new(line, Ex::Infix(right, ">>".to_owned(), left)),
        _ => Expr::new(line, Ex::Infix(left, op.to_owned(), right)),
    }
}

/// A type by its F# name.
fn named_type(name: &str, args: Vec<Type>) -> Type {
    let mut args = args;
    match last_part(name) {
        "list" | "List" | "seq" | "array" | "ResizeArray" if args.len() == 1 => {
            Type::array(args.remove(0))
        }
        "option" | "Option" | "voption" | "ValueOption" if args.len() == 1 => {
            let inner = args.remove(0);
            Type {
                nullable: true,
                ..inner
            }
        }
        "Map" | "IDictionary" | "Dictionary" if args.len() == 2 => Type::of("Dictionary", args),
        // F#'s `float` has the size of C#'s `double`.
        "float" => Type::plain("double"),
        "float32" | "single" => Type::plain("float"),
        "unit" => Type::plain("void"),
        "obj" => Type::plain("object"),
        _ => Type::of(name, args),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(source: &str) -> Unit {
        lower(source, "src/App.fs")
    }

    #[test]
    fn modules_records_and_functions() {
        let u = unit(
            "namespace Shop\n\nopen Giraffe\n\ntype Order =\n    { Id: int\n      Note: string option }\n\nmodule Handlers =\n    let find (id: int) next ctx =\n        json id next ctx\n    let size = 3\n",
        );
        assert_eq!(u.pkg, "Shop");
        assert_eq!(u.imports[0].path, "Giraffe");
        let order = &u.classes[0];
        assert_eq!(
            (order.fq.as_str(), order.kind),
            ("Shop.Order", Kind::Record)
        );
        assert!(order.fields[1].optional);
        let handlers = &u.classes[1];
        assert_eq!(handlers.fq, "Shop.Handlers");
        assert_eq!(handlers.methods[0].params.len(), 3);
        assert_eq!(handlers.fields[0].name, "size");
    }

    #[test]
    fn a_file_without_a_module_has_its_own_name() {
        let u = unit("let a = 1\nlet b = 2\nprintfn \"%d\" a\n");
        let m = &u.classes[0];
        assert_eq!(m.name, "App");
        assert_eq!(m.fields.len(), 2);
        assert_eq!(m.methods[0].name, "main");
    }

    #[test]
    fn lines_belong_together_by_their_column() {
        let u = unit(
            "let app =\n    choose [\n        GET >=> choose [\n            route \"/a\" >=> text \"a\"\n            route \"/b\" >=> text \"b\"\n        ]\n        POST\n        >=> route \"/c\"\n    ]\n",
        );
        let init = u.classes[0].fields[0].init.clone().expect("a value");
        let choose = init.as_call().expect("a call");
        let Ex::List(items) = &*choose.args[0].value.ex else {
            panic!("a list")
        };
        assert_eq!(items.len(), 2);
        let Ex::Infix(_, op, inner) = &*items[0].ex else {
            panic!("an operator")
        };
        assert_eq!(op, ">=>");
        let Ex::List(inner) = &*inner.as_call().expect("a call").args[0].value.ex else {
            panic!("a list")
        };
        assert_eq!(inner.len(), 2);
    }

    #[test]
    fn pipes_blocks_and_branches() {
        let u = unit(
            "let run x =\n    task {\n        let! order = load x\n        match order with\n        | Some o -> return! json o\n        | None -> return! text \"no\"\n    }\nlet y = 1 |> add 2\n",
        );
        let m = &u.classes[0];
        let y = m.fields[0].init.clone().expect("a value");
        let add = y.as_call().expect("a call");
        assert_eq!((add.name.as_str(), add.args.len()), ("add", 2));
        let body = m.methods[0].body.clone().expect("a body");
        let mut calls = Vec::new();
        visit(&body, &mut |e| {
            calls.extend(e.as_call().map(|c| c.name.clone()))
        });
        assert_eq!(calls, ["load", "json", "text"]);
    }
}
