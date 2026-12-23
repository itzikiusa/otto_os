//! One program model for Java, Kotlin, C# and F#.
//!
//! The languages declare web routes in the same few ways: annotated
//! classes, and calls that take a path and a handler. Lowering their syntax trees
//! into this model lets one evaluator and one set of framework readers serve
//! all of them.

use std::rc::Rc;

/// Source language of a declaration, for the few rules that differ. F# counts as
/// C#: both use each other's types and libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tongue {
    Java,
    Kotlin,
    CSharp,
}

/// A type as written, or resolved when names were replaced by class identities.
///
/// Special names: `[]` is an array of its one argument, `fn` a function type
/// whose last argument is the result, `fn.` one with a receiver as its first
/// argument, `*` a wildcard and `{}` an object known by its `fields`.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Type {
    pub name: String,
    pub args: Vec<Type>,
    pub nullable: bool,
    pub fields: Vec<(String, Type)>,
}

impl Type {
    pub fn plain(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }

    pub fn of(name: &str, args: Vec<Type>) -> Self {
        Self {
            name: name.to_owned(),
            args,
            ..Self::default()
        }
    }

    pub fn array(item: Type) -> Self {
        Self::of("[]", vec![item])
    }

    /// The last part of a dotted name.
    pub fn simple(&self) -> &str {
        last_part(&self.name)
    }

    pub fn arg(&self, i: usize) -> Option<&Type> {
        self.args.get(i)
    }
}

/// The part after the last dot.
pub(crate) fn last_part(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// An argument of a call or an annotation.
#[derive(Debug, Clone)]
pub(crate) struct Arg {
    pub name: Option<String>,
    pub value: Expr,
}

/// An annotation (Java, Kotlin) or attribute (C#).
#[derive(Debug, Clone, Default)]
pub(crate) struct Anno {
    /// Without a package and without C#'s `Attribute` ending.
    pub name: String,
    pub types: Vec<Type>,
    pub args: Vec<Arg>,
    pub line: u32,
}

impl Anno {
    /// The value of a named argument.
    pub fn get(&self, name: &str) -> Option<&Expr> {
        self.args
            .iter()
            .find(|a| a.name.as_deref() == Some(name))
            .map(|a| &a.value)
    }

    /// The first unnamed argument, or the one called `value`.
    pub fn value(&self) -> Option<&Expr> {
        self.args
            .iter()
            .find(|a| a.name.is_none())
            .map(|a| &a.value)
            .or_else(|| self.get("value"))
    }

    /// Every unnamed argument.
    pub fn values(&self) -> Vec<&Expr> {
        self.args
            .iter()
            .filter(|a| a.name.is_none())
            .map(|a| &a.value)
            .collect()
    }

    /// The first of several names that is given.
    pub fn first_of(&self, names: &[&str]) -> Option<&Expr> {
        names.iter().find_map(|n| self.get(n))
    }
}

pub(crate) fn anno<'a>(annos: &'a [Anno], name: &str) -> Option<&'a Anno> {
    annos.iter().find(|a| a.name == name)
}

pub(crate) fn has_anno(annos: &[Anno], names: &[&str]) -> bool {
    annos.iter().any(|a| names.contains(&a.name.as_str()))
}

#[derive(Debug, Clone)]
pub(crate) enum Piece {
    Text(String),
    Hole(Expr),
}

#[derive(Debug, Clone)]
pub(crate) struct Expr {
    pub line: u32,
    pub ex: Rc<Ex>,
}

impl Expr {
    pub fn new(line: u32, ex: Ex) -> Self {
        Self {
            line,
            ex: Rc::new(ex),
        }
    }

    /// The text of a string without holes.
    pub fn as_str(&self) -> Option<String> {
        match &*self.ex {
            Ex::Str(pieces) => {
                let mut out = String::new();
                for piece in pieces {
                    match piece {
                        Piece::Text(t) => out.push_str(t),
                        Piece::Hole(_) => return None,
                    }
                }
                Some(out)
            }
            _ => None,
        }
    }

    pub fn as_name(&self) -> Option<&str> {
        match &*self.ex {
            Ex::Name(name) => Some(name),
            _ => None,
        }
    }

    /// `a.b.c` as text, for a chain of plain names.
    pub fn dotted(&self) -> Option<String> {
        match &*self.ex {
            Ex::Name(name) => Some(name.clone()),
            Ex::Member(target, name) => Some(format!("{}.{name}", target.dotted()?)),
            _ => None,
        }
    }

    /// The last name of a chain: `GET` in `HttpMethod.GET`.
    pub fn tail(&self) -> Option<&str> {
        match &*self.ex {
            Ex::Name(name) | Ex::Member(_, name) => Some(name),
            _ => None,
        }
    }

    pub fn as_call(&self) -> Option<&Call> {
        match &*self.ex {
            Ex::Call(call) => Some(call),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub recv: Option<Expr>,
    pub name: String,
    pub types: Vec<Type>,
    pub args: Vec<Arg>,
}

impl Call {
    /// The i-th argument by position, whatever its name.
    pub fn arg(&self, i: usize) -> Option<&Expr> {
        self.args.get(i).map(|a| &a.value)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct New {
    pub ty: Type,
    pub args: Vec<Arg>,
    /// Properties set in an initializer.
    pub init: Vec<(String, Expr)>,
    /// Elements of a collection initializer.
    pub items: Vec<Expr>,
    /// Members of an anonymous class.
    pub body: Option<Rc<Class>>,
}

#[derive(Debug, Clone)]
pub(crate) enum Ex {
    Str(Vec<Piece>),
    Int(i64),
    Float,
    Bool(bool),
    Null,
    Name(String),
    This,
    Member(Expr, String),
    Call(Call),
    /// A value that is itself called: `("/a" bind GET)(handler)`.
    Invoke(Expr, Vec<Arg>),
    New(New),
    Lambda(Rc<Lambda>),
    /// Binary operators and Kotlin's infix functions.
    Infix(Expr, String, Expr),
    Index(Expr, Vec<Expr>),
    /// `target::name`; no target for a top-level function.
    Ref(Option<Expr>, String),
    TypeOf(Type),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    /// `when` and `switch`: the subject and what each branch does.
    Pick(Option<Expr>, Vec<Vec<Stmt>>),
    /// `a ?: b`: the second one when the first one is null.
    Else(Expr, Expr),
    Try(Vec<Stmt>, Vec<Vec<Stmt>>),
    List(Vec<Expr>),
    /// An anonymous object with named values.
    Object(Vec<(String, Expr)>),
    Assign(Expr, String, Expr),
    Cast(Expr, Type),
    Do(Vec<Stmt>),
    Ret(Option<Expr>),
    Throw(Expr),
    /// Anything else, with the expressions inside it.
    Other(Vec<Expr>),
}

#[derive(Debug, Clone)]
pub(crate) struct Lambda {
    pub params: Vec<Param>,
    pub body: Vec<Stmt>,
    pub line: u32,
    /// C# allows attributes on a lambda.
    pub annos: Vec<Anno>,
}

#[derive(Debug, Clone)]
pub(crate) enum Stmt {
    Let {
        name: String,
        ty: Option<Type>,
        value: Option<Expr>,
    },
    /// Several names from one value.
    Unpack(Vec<String>, Expr),
    Expr(Expr),
    For(String, Option<Type>, Expr, Vec<Stmt>),
    Loop(Vec<Stmt>),
    Func(Rc<Func>),
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Param {
    pub name: String,
    pub ty: Option<Type>,
    pub annos: Vec<Anno>,
    pub default: Option<Expr>,
    /// C#'s `this` parameter of an extension method, `ref`, `params` and so on.
    pub mods: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Func {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Option<Type>,
    /// Receiver type of a Kotlin extension function.
    pub receiver: Option<Type>,
    pub generics: Vec<String>,
    /// `None` for an abstract method.
    pub body: Option<Vec<Stmt>>,
    pub annos: Vec<Anno>,
    pub mods: Vec<String>,
    pub line: u32,
    pub doc: Option<String>,
    /// Identity of the class it belongs to.
    pub owner: Option<String>,
    pub file: Rc<str>,
}

impl Func {
    pub fn is(&self, modifier: &str) -> bool {
        self.mods.iter().any(|m| m == modifier)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Field {
    pub name: String,
    pub ty: Option<Type>,
    pub init: Option<Expr>,
    pub annos: Vec<Anno>,
    pub mods: Vec<String>,
    pub line: u32,
    pub doc: Option<String>,
    /// Declared in the constructor's parameter list.
    pub param: bool,
    /// Has a default value or is set elsewhere, so a caller may leave it out.
    pub optional: bool,
}

impl Field {
    pub fn is(&self, modifier: &str) -> bool {
        self.mods.iter().any(|m| m == modifier)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Class,
    Interface,
    Enum,
    Record,
    Object,
    Annotation,
}

#[derive(Debug, Clone)]
pub(crate) struct EnumItem {
    pub name: String,
    pub args: Vec<Arg>,
    pub annos: Vec<Anno>,
}

#[derive(Debug, Clone)]
pub(crate) struct Class {
    pub name: String,
    /// Package and enclosing classes: the identity of the class.
    pub fq: String,
    pub pkg: String,
    pub outer: Option<String>,
    pub kind: Kind,
    pub tongue: Tongue,
    pub generics: Vec<String>,
    pub parents: Vec<Type>,
    /// Arguments handed to the parent's constructor.
    pub super_args: Vec<Arg>,
    pub annos: Vec<Anno>,
    pub mods: Vec<String>,
    pub fields: Vec<Field>,
    pub methods: Vec<Rc<Func>>,
    pub ctors: Vec<Rc<Func>>,
    /// Initializer blocks.
    pub inits: Vec<Stmt>,
    pub items: Vec<EnumItem>,
    pub file: Rc<str>,
    pub line: u32,
    pub doc: Option<String>,
}

impl Class {
    pub fn is(&self, modifier: &str) -> bool {
        self.mods.iter().any(|m| m == modifier)
    }

    pub fn is_abstract(&self) -> bool {
        self.kind == Kind::Interface
            || self.is("abstract")
            || self.is("sealed") && self.tongue == Tongue::Kotlin
    }

    pub fn method(&self, name: &str) -> Option<&Rc<Func>> {
        self.methods.iter().find(|m| m.name == name)
    }

    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Import {
    pub path: String,
    pub alias: Option<String>,
    /// Everything below `path`.
    pub all: bool,
}

/// Call `f` on every expression below some statements, outer ones first.
pub(crate) fn visit(stmts: &[Stmt], f: &mut dyn FnMut(&Expr)) {
    for stmt in stmts {
        match stmt {
            Stmt::Let { value, .. } => {
                if let Some(e) = value {
                    visit_expr(e, f);
                }
            }
            Stmt::Unpack(_, e) | Stmt::Expr(e) => visit_expr(e, f),
            Stmt::For(_, _, e, body) => {
                visit_expr(e, f);
                visit(body, f);
            }
            Stmt::Loop(body) => visit(body, f),
            Stmt::Func(func) => visit(func.body.as_deref().unwrap_or(&[]), f),
        }
    }
}

pub(crate) fn visit_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    match &*e.ex {
        Ex::Str(pieces) => {
            for piece in pieces {
                if let Piece::Hole(h) = piece {
                    visit_expr(h, f);
                }
            }
        }
        Ex::Member(a, _) | Ex::Cast(a, _) | Ex::Throw(a) => visit_expr(a, f),
        Ex::Call(c) => {
            if let Some(r) = &c.recv {
                visit_expr(r, f);
            }
            for a in &c.args {
                visit_expr(&a.value, f);
            }
        }
        Ex::Invoke(a, args) => {
            visit_expr(a, f);
            for a in args {
                visit_expr(&a.value, f);
            }
        }
        Ex::New(new) => {
            for a in &new.args {
                visit_expr(&a.value, f);
            }
            for (_, v) in &new.init {
                visit_expr(v, f);
            }
            for v in &new.items {
                visit_expr(v, f);
            }
            if let Some(class) = &new.body {
                visit_class(class, f);
            }
        }
        Ex::Lambda(l) => visit(&l.body, f),
        Ex::Infix(a, _, b) | Ex::Assign(a, _, b) => {
            visit_expr(a, f);
            visit_expr(b, f);
        }
        Ex::Else(a, b) => {
            visit_expr(a, f);
            visit_expr(b, f);
        }
        Ex::Index(a, list) => {
            visit_expr(a, f);
            for v in list {
                visit_expr(v, f);
            }
        }
        Ex::Ref(Some(a), _) | Ex::Ret(Some(a)) => visit_expr(a, f),
        Ex::If(test, then, other) => {
            visit_expr(test, f);
            visit(then, f);
            visit(other, f);
        }
        Ex::Pick(subject, list) => {
            if let Some(s) = subject {
                visit_expr(s, f);
            }
            for branch in list {
                visit(branch, f);
            }
        }
        Ex::Try(body, catches) => {
            visit(body, f);
            for catch in catches {
                visit(catch, f);
            }
        }
        Ex::List(list) | Ex::Other(list) => {
            for v in list {
                visit_expr(v, f);
            }
        }
        Ex::Object(fields) => {
            for (_, v) in fields {
                visit_expr(v, f);
            }
        }
        Ex::Do(body) => visit(body, f),
        Ex::Int(_)
        | Ex::Float
        | Ex::Bool(_)
        | Ex::Null
        | Ex::Name(_)
        | Ex::This
        | Ex::TypeOf(_)
        | Ex::Ref(None, _)
        | Ex::Ret(None) => {}
    }
}

/// Every expression in the members of a class.
pub(crate) fn visit_class(class: &Class, f: &mut dyn FnMut(&Expr)) {
    for a in &class.super_args {
        visit_expr(&a.value, f);
    }
    for field in &class.fields {
        if let Some(e) = &field.init {
            visit_expr(e, f);
        }
    }
    visit(&class.inits, f);
    for func in class.methods.iter().chain(&class.ctors) {
        visit(func.body.as_deref().unwrap_or(&[]), f);
    }
}

/// One source file.
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub file: Rc<str>,
    pub tongue: Tongue,
    pub pkg: String,
    pub imports: Vec<Import>,
    /// Every class, nested ones included.
    pub classes: Vec<Rc<Class>>,
    pub funcs: Vec<Rc<Func>>,
    /// Top-level values.
    pub fields: Vec<Field>,
    /// Top-level statements of a C# program.
    pub stmts: Vec<Stmt>,
}

impl Unit {
    pub fn is_fsharp(&self) -> bool {
        self.file.ends_with(".fs")
    }

    pub fn imports_from(&self, prefix: &str) -> bool {
        self.imports.iter().any(|i| {
            i.path == prefix
                || i.path
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
    }
}
