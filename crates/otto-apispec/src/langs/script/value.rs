//! Values met while following a script.
//!
//! What the code computes is kept as far as it can be known: strings, lists,
//! objects, functions, classes. Everything else is a [`Sym`]: a call or a member
//! of something outside the repository, kept as written so that a later step can
//! still tell what it is, for example a schema builder chain.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::graph::Router;
use crate::ast::Nd;

/// Bytes of a text that is kept, and items of a list that is put together.
pub(crate) const MOST_TEXT: usize = 1 << 20;
pub(crate) const MOST_ITEMS: usize = 20_000;

/// Whether a text of so many pieces, each up to that long, is short enough.
pub(crate) fn fits(pieces: usize, longest: usize) -> bool {
    pieces.saturating_mul(longest) <= MOST_TEXT
}

#[derive(Clone)]
pub(crate) enum Val {
    /// JavaScript's undefined, or a Python function without a result.
    Nothing,
    Null,
    Bool(bool),
    Int(i64),
    Num(f64),
    Str(Rc<str>),
    Regex(Rc<str>),
    List(Rc<ListVal>),
    Map(Rc<MapVal>),
    Func(Rc<Func>),
    Class(Rc<Class>),
    Inst(Rc<Inst>),
    /// A file of the repository, by its index.
    Module(usize),
    Router(Rc<Router>),
    Sym(Rc<Sym>),
    /// One of several, depending on something only known at run time.
    OneOf(Rc<Vec<Val>>),
}

/// The items of a list.
#[derive(Default)]
pub(crate) struct ListVal(RefCell<Vec<Val>>, Cell<bool>);

impl ListVal {
    /// Python tells tuples from lists.
    pub fn is_tuple(&self) -> bool {
        self.1.get()
    }
}

impl std::ops::Deref for ListVal {
    type Target = RefCell<Vec<Val>>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// An object or dictionary, in insertion order.
#[derive(Default)]
pub(crate) struct MapVal {
    pub items: RefCell<Vec<(String, Val)>>,
    /// Something that is not known was merged in.
    pub open: Cell<bool>,
    /// File and line of an object written in the code.
    pub place: RefCell<Option<(String, u32)>>,
}

pub(crate) struct Func {
    pub name: String,
    pub nd: Nd,
    pub scope: Rc<Scope>,
    pub this: Option<Val>,
    /// The class a method was found in.
    pub owner: Option<Rc<Class>>,
    pub module: usize,
    /// Evaluated decorators, outermost first, with their line.
    pub decorators: Vec<(Val, u32)>,
    pub props: RefCell<Vec<(String, Val)>>,
}

pub(crate) struct Class {
    pub name: String,
    pub nd: Nd,
    pub scope: Rc<Scope>,
    pub module: usize,
    pub bases: Vec<Val>,
    pub decorators: Vec<(Val, u32)>,
    pub methods: RefCell<Vec<(String, Rc<Func>)>>,
    /// Class-level values.
    pub statics: RefCell<Vec<(String, Val)>>,
    /// The bases at any depth, once somebody asked.
    pub above: OnceCell<Vec<Rc<Class>>>,
}

pub(crate) struct Inst {
    pub class: Rc<Class>,
    pub props: RefCell<Vec<(String, Val)>>,
}

pub(crate) struct Scope {
    pub vars: RefCell<HashMap<String, Val>>,
    pub parent: Option<Rc<Scope>>,
    pub module: usize,
}

/// A declared type.
#[derive(Clone)]
pub(crate) enum Ty {
    /// A type written in the code, with the file it is written in and the
    /// types its parameters stand for.
    Written {
        nd: Nd,
        module: usize,
        binds: Rc<Vec<(String, Ty)>>,
    },
    /// Already known as a schema.
    Schema(Rc<Value>),
}

pub(crate) struct Sym {
    pub kind: SymKind,
    pub at: Option<Nd>,
    pub ty: Option<Ty>,
}

pub(crate) enum SymKind {
    /// Something a library exports; the names below the package follow.
    Ext {
        pkg: String,
        path: Vec<String>,
    },
    Member {
        of: Val,
        name: String,
    },
    Call {
        of: Val,
        args: Vec<Val>,
        named: Vec<(String, Val)>,
    },
    /// An environment variable.
    Env(String),
    /// Part of the request or the response of the handler being followed.
    Http(Http),
    /// Not known, with the text it was written as.
    Opaque(String),
}

/// Request and response objects as the frameworks hand them out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Http {
    /// The request object, by framework family.
    Request(&'static str),
    Response(&'static str),
    /// One object for both, such as Koa's ctx.
    Context(&'static str),
    Next,
    Query,
    Params,
    Headers,
    Cookies,
    Body,
    Form,
    Files,
    Session,
    User,
    Method,
    Url,
    /// Only the path of the address.
    Path,
    /// One value sent by the client.
    Field(Slot, String),
    /// A piece of the text of the Cookie header, and its two halves.
    CookiePair,
    CookieName,
    CookieValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    Query,
    Path,
    Header,
    Cookie,
    Body,
    Form,
}

/// What was called, with what in order and with what by name.
pub(crate) type CallParts<'a> = (&'a Val, &'a [Val], &'a [(String, Val)]);

impl Val {
    pub fn str(text: impl AsRef<str>) -> Val {
        let text = text.as_ref();
        // A text put together again and again can take all the memory there is.
        if text.len() > MOST_TEXT {
            return Val::typed(Ty::Schema(Rc::new(json!({"type": "string"}))), None);
        }
        Val::Str(Rc::from(text))
    }

    /// A list put together from others.
    pub fn joined_list(items: Vec<Val>) -> Val {
        if items.len() > MOST_ITEMS {
            return Val::opaque(None);
        }
        Val::list(items)
    }

    pub fn list(items: Vec<Val>) -> Val {
        Val::List(Rc::new(ListVal(RefCell::new(items), Cell::new(false))))
    }

    pub fn tuple(items: Vec<Val>) -> Val {
        Val::List(Rc::new(ListVal(RefCell::new(items), Cell::new(true))))
    }

    pub fn map(items: Vec<(String, Val)>) -> Val {
        Val::Map(Rc::new(MapVal {
            items: RefCell::new(items),
            open: Cell::new(false),
            place: RefCell::new(None),
        }))
    }

    pub fn opaque(nd: Option<&Nd>) -> Val {
        let text = nd.map(|n| short(n.text())).unwrap_or_default();
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Opaque(text),
            at: nd.cloned(),
            ty: None,
        }))
    }

    /// An unknown value of a known type.
    pub fn typed(ty: Ty, nd: Option<&Nd>) -> Val {
        let text = nd.map(|n| short(n.text())).unwrap_or_default();
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Opaque(text),
            at: nd.cloned(),
            ty: Some(ty),
        }))
    }

    pub fn shaped(schema: Value) -> Val {
        Val::typed(Ty::Schema(Rc::new(schema)), None)
    }

    /// The body of the request as text.
    pub fn body_text() -> Val {
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Call {
                of: Val::ext("%body", &["text"]),
                args: Vec::new(),
                named: Vec::new(),
            },
            at: None,
            ty: Some(Ty::Schema(Rc::new(serde_json::json!({"type": "string"})))),
        }))
    }

    pub fn ext(pkg: &str, path: &[&str]) -> Val {
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Ext {
                pkg: pkg.to_owned(),
                path: path.iter().map(|p| (*p).to_owned()).collect(),
            },
            at: None,
            ty: None,
        }))
    }

    pub fn http(what: Http) -> Val {
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Http(what),
            at: None,
            ty: None,
        }))
    }

    pub fn member(of: Val, name: &str, nd: Option<&Nd>) -> Val {
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Member {
                of,
                name: name.to_owned(),
            },
            at: nd.cloned(),
            ty: None,
        }))
    }

    pub fn call(of: Val, args: Vec<Val>, named: Vec<(String, Val)>, nd: Option<&Nd>) -> Val {
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Call { of, args, named },
            at: nd.cloned(),
            ty: None,
        }))
    }

    /// One of these; a single one is returned as it is.
    pub fn one_of(vals: Vec<Val>) -> Val {
        let mut flat: Vec<Val> = Vec::new();
        for val in vals {
            match val {
                Val::OneOf(inner) => flat.extend(inner.iter().cloned()),
                other => flat.push(other),
            }
        }
        if flat.len() > 200 {
            // Joined again and again, the same values would come back twice as often.
            let mut seen = std::collections::HashSet::new();
            flat.retain(|v| v.address() == 0 || seen.insert(v.address()));
            if flat.len() > MOST_ITEMS {
                return Val::opaque(None);
            }
        }
        match flat.len() {
            0 => Val::Nothing,
            1 => flat.remove(0),
            _ => {
                let first = flat[0].as_str();
                if first.is_some() && flat.iter().all(|v| v.as_str() == first) {
                    return flat.remove(0);
                }
                Val::OneOf(Rc::new(flat))
            }
        }
    }

    pub fn as_str(&self) -> Option<String> {
        match self {
            Val::Str(s) => Some(s.to_string()),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Val::Int(i) => Some(*i),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => Some(*n as i64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Val::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_sym(&self) -> Option<&Sym> {
        match self {
            Val::Sym(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_http(&self) -> Option<&Http> {
        match self.as_sym()?.kind {
            SymKind::Http(ref h) => Some(h),
            _ => None,
        }
    }

    pub fn as_router(&self) -> Option<Rc<Router>> {
        match self {
            Val::Router(r) => Some(Rc::clone(r)),
            _ => None,
        }
    }

    pub fn is_nothing(&self) -> bool {
        matches!(self, Val::Nothing | Val::Null)
    }

    pub fn is_callable(&self) -> bool {
        matches!(self, Val::Func(_) | Val::Class(_))
    }

    /// Nothing at all is known of the value.
    pub fn is_opaque(&self) -> bool {
        self.as_sym()
            .is_some_and(|s| matches!(s.kind, SymKind::Opaque(_)) && s.ty.is_none())
    }

    /// The text of a value where strings and numbers are joined.
    pub fn display(&self) -> Option<String> {
        match self {
            Val::Str(s) => Some(s.to_string()),
            Val::Int(i) => Some(i.to_string()),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => Some((*n as i64).to_string()),
            Val::Num(n) => Some(n.to_string()),
            Val::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }

    /// Whether the value counts as true, when that is known.
    pub fn truthy(&self) -> Option<bool> {
        match self {
            Val::Nothing | Val::Null => Some(false),
            Val::Bool(b) => Some(*b),
            Val::Int(i) => Some(*i != 0),
            Val::Num(n) => Some(*n != 0.0),
            Val::Str(s) => Some(!s.is_empty()),
            Val::Sym(_) | Val::OneOf(_) => None,
            _ => Some(true),
        }
    }

    /// The entry of an object or dictionary.
    pub fn entry(&self, key: &str) -> Option<Val> {
        match self {
            Val::Map(m) => m.get(key),
            Val::Inst(i) => find(&i.props.borrow(), key),
            _ => None,
        }
    }

    /// Where an object is written.
    pub fn place(&self) -> Option<(String, u32)> {
        match self {
            Val::Map(m) => m.place.borrow().clone(),
            _ => None,
        }
    }

    pub fn entries(&self) -> Vec<(String, Val)> {
        match self {
            Val::Map(m) => m.items.borrow().clone(),
            _ => Vec::new(),
        }
    }

    /// The items of a list; any other value is a list of itself.
    pub fn items(&self) -> Vec<Val> {
        match self {
            Val::List(l) => l.borrow().clone(),
            Val::Nothing => Vec::new(),
            other => vec![other.clone()],
        }
    }

    /// Package and dotted name of something a library exports.
    pub fn ext_name(&self) -> Option<(&str, String)> {
        match &self.as_sym()?.kind {
            SymKind::Ext { pkg, path } => Some((pkg.as_str(), path.join("."))),
            _ => None,
        }
    }

    /// For a call: what was called and with which arguments.
    pub fn as_call(&self) -> Option<CallParts<'_>> {
        match &self.as_sym()?.kind {
            SymKind::Call { of, args, named } => Some((of, args, named)),
            _ => None,
        }
    }

    /// For a member: its owner and its name.
    pub fn as_member(&self) -> Option<(&Val, &str)> {
        match &self.as_sym()?.kind {
            SymKind::Member { of, name } => Some((of, name)),
            _ => None,
        }
    }

    /// The outermost library name a chain of calls and members starts from.
    pub fn origin(&self) -> Option<(&str, String)> {
        let mut at = self;
        // Nobody writes longer chains, and each link asks for its start again.
        for _ in 0..1_000 {
            match &at.as_sym()?.kind {
                SymKind::Ext { pkg, path } => return Some((pkg.as_str(), path.join("."))),
                SymKind::Member { of, .. } | SymKind::Call { of, .. } => at = of,
                _ => return None,
            }
        }
        None
    }

    /// Every name on a chain of calls and members, for telling what it is about.
    pub fn words(&self) -> String {
        if super::out_of_stack() {
            return String::new();
        }
        match self {
            Val::Func(f) => f.name.clone(),
            Val::Class(c) => c.name.clone(),
            Val::Inst(i) => i.class.name.clone(),
            Val::Sym(s) => match &s.kind {
                SymKind::Ext { pkg, path } => format!("{pkg} {}", path.join(" ")),
                SymKind::Member { of, name } => format!("{} {name}", of.words()),
                SymKind::Call { of, args, .. } => {
                    let mut out = of.words();
                    for arg in args.iter().take(3) {
                        if let Some(text) = arg.as_str() {
                            out.push(' ');
                            out.push_str(&text);
                        }
                    }
                    out
                }
                SymKind::Opaque(text) => text.clone(),
                SymKind::Env(name) => name.clone(),
                SymKind::Http(_) => String::new(),
            },
            _ => String::new(),
        }
    }

    /// Write down what the value is, so that two calls with the same values can
    /// be told to be the same. Fails for a value that belongs to one request, and
    /// for a large one.
    pub fn mark(&self, out: &mut String, left: &mut u32) -> bool {
        use std::fmt::Write;
        if *left == 0 || super::out_of_stack() {
            return false;
        }
        *left -= 1;
        let mut all = |mut vals: &mut dyn Iterator<Item = &Val>, out: &mut String| {
            out.push('(');
            let good = Iterator::all(&mut vals, |v| {
                let good = v.mark(out, left);
                out.push(',');
                good
            });
            out.push(')');
            good
        };
        match self {
            Val::Nothing => out.push('n'),
            Val::Null => out.push('0'),
            Val::Bool(b) => {
                let _ = write!(out, "{b}");
            }
            Val::Int(i) => {
                let _ = write!(out, "{i}");
            }
            Val::Num(n) => {
                let _ = write!(out, "{n:?}");
            }
            Val::Str(s) if s.len() < 200 => {
                let _ = write!(out, "{s:?}");
            }
            Val::Str(_) | Val::Router(_) => return false,
            Val::Regex(r) => {
                let _ = write!(out, "/{r:?}/");
            }
            Val::Module(id) => {
                let _ = write!(out, "m{id}");
            }
            Val::Class(c) => {
                let _ = write!(out, "c{:?}", c.nd.id());
            }
            Val::List(l) => return all(&mut l.borrow().iter(), out),
            Val::OneOf(l) => {
                out.push('|');
                return all(&mut l.iter(), out);
            }
            Val::Map(m) => {
                let _ = write!(out, "{}", if m.open.get() { "{+" } else { "{" });
                return m.items.borrow().iter().all(|(name, val)| {
                    let _ = write!(out, "{name:?}:");
                    all(&mut std::iter::once(val), out)
                });
            }
            Val::Inst(i) => {
                let _ = write!(out, "i{:?}", i.class.nd.id());
                return i.props.borrow().iter().all(|(name, val)| {
                    let _ = write!(out, "{name:?}:");
                    all(&mut std::iter::once(val), out)
                });
            }
            Val::Func(f) => {
                // What a function inside another one sees is different each time.
                if f.scope.parent.is_some() {
                    return false;
                }
                let _ = write!(out, "f{:?}", f.nd.id());
                return all(&mut f.this.iter(), out);
            }
            Val::Sym(sym) => {
                match &sym.ty {
                    None => {}
                    Some(Ty::Schema(schema)) => {
                        let text = schema.to_string();
                        if text.len() > 500 {
                            return false;
                        }
                        let _ = write!(out, "t{text}");
                    }
                    Some(Ty::Written { nd, module, binds }) if binds.is_empty() => {
                        let _ = write!(out, "t{:?}{module}", nd.id());
                    }
                    Some(Ty::Written { .. }) => return false,
                }
                match &sym.kind {
                    SymKind::Http(_) => return false,
                    SymKind::Env(name) => {
                        let _ = write!(out, "${name}");
                    }
                    SymKind::Opaque(text) => {
                        let _ = write!(out, "?{text:?}");
                    }
                    SymKind::Ext { pkg, path } => {
                        let _ = write!(out, "e{pkg:?}{path:?}");
                    }
                    SymKind::Member { of, name } => {
                        let _ = write!(out, ".{name:?}");
                        return all(&mut std::iter::once(of), out);
                    }
                    SymKind::Call { of, args, named } => {
                        out.push('!');
                        for (name, _) in named {
                            let _ = write!(out, "{name:?}=");
                        }
                        let rest = args.iter().chain(named.iter().map(|(_, v)| v));
                        return all(&mut std::iter::once(of).chain(rest), out);
                    }
                }
            }
        }
        true
    }

    /// Identity for recursion guards.
    pub fn address(&self) -> usize {
        match self {
            Val::List(l) => Rc::as_ptr(l) as *const u8 as usize,
            Val::Map(m) => Rc::as_ptr(m) as *const u8 as usize,
            Val::Func(f) => Rc::as_ptr(f) as *const u8 as usize,
            Val::Class(c) => Rc::as_ptr(c) as *const u8 as usize,
            Val::Inst(i) => Rc::as_ptr(i) as *const u8 as usize,
            Val::Router(r) => Rc::as_ptr(r) as *const u8 as usize,
            Val::Sym(s) => Rc::as_ptr(s) as *const u8 as usize,
            _ => 0,
        }
    }

    /// The value as JSON, when all of it is plain data.
    pub fn to_json(&self) -> Option<Value> {
        self.to_json_at(0)
    }

    fn to_json_at(&self, depth: u32) -> Option<Value> {
        if depth > 24 {
            return None;
        }
        Some(match self {
            Val::Null | Val::Nothing => Value::Null,
            Val::Bool(b) => json!(b),
            Val::Int(i) => json!(i),
            Val::Num(_) => match self.as_int() {
                Some(i) => json!(i),
                None => match self {
                    Val::Num(n) => json!(n),
                    _ => return None,
                },
            },
            Val::Str(s) => json!(s.to_string()),
            Val::List(l) => {
                let mut out = Vec::new();
                for item in l.borrow().iter() {
                    out.push(item.to_json_at(depth + 1)?);
                }
                Value::Array(out)
            }
            Val::Map(m) => {
                if m.open.get() {
                    return None;
                }
                let mut out = Map::new();
                for (key, val) in m.items.borrow().iter() {
                    out.insert(key.clone(), val.to_json_at(depth + 1)?);
                }
                Value::Object(out)
            }
            _ => return None,
        })
    }
}

// ----- Letting values go -----

// A program can put one value into the next a million times, in a loop or in
// generated code. Dropping the outermost would go down one call per level, so
// what is inside waits in a list instead.
thread_local! {
    static LEAVING: RefCell<Vec<Val>> = const { RefCell::new(Vec::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn let_go(vals: impl IntoIterator<Item = Val>) {
    let mut vals = vals
        .into_iter()
        .filter(|v| {
            !matches!(
                v,
                Val::Nothing | Val::Null | Val::Bool(_) | Val::Int(_) | Val::Num(_)
            )
        })
        .peekable();
    if vals.peek().is_none() {
        return;
    }
    // While the thread ends there is no list any more.
    let kept = LEAVING.try_with(|list| list.borrow_mut().extend(vals));
    if kept.is_err() || BUSY.try_with(|busy| busy.replace(true)).unwrap_or(true) {
        return;
    }
    while let Ok(Some(val)) = LEAVING.try_with(|list| list.borrow_mut().pop()) {
        drop(val);
    }
    let _ = BUSY.try_with(|busy| busy.set(false));
}

impl Drop for ListVal {
    fn drop(&mut self) {
        let_go(std::mem::take(self.0.get_mut()));
    }
}

impl Drop for MapVal {
    fn drop(&mut self) {
        let_go(
            std::mem::take(self.items.get_mut())
                .into_iter()
                .map(|(_, v)| v),
        );
    }
}

impl Drop for Inst {
    fn drop(&mut self) {
        let_go(
            std::mem::take(self.props.get_mut())
                .into_iter()
                .map(|(_, v)| v),
        );
    }
}

impl Drop for Func {
    fn drop(&mut self) {
        let props = std::mem::take(self.props.get_mut())
            .into_iter()
            .map(|(_, v)| v);
        let decorators = std::mem::take(&mut self.decorators)
            .into_iter()
            .map(|(v, _)| v);
        let_go(props.chain(decorators).chain(self.this.take()));
    }
}

impl Drop for Class {
    fn drop(&mut self) {
        let statics = std::mem::take(self.statics.get_mut())
            .into_iter()
            .map(|(_, v)| v);
        let decorators = std::mem::take(&mut self.decorators)
            .into_iter()
            .map(|(v, _)| v);
        let_go(
            statics
                .chain(decorators)
                .chain(std::mem::take(&mut self.bases)),
        );
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let_go(std::mem::take(self.vars.get_mut()).into_values());
    }
}

impl Drop for Sym {
    fn drop(&mut self) {
        match std::mem::replace(&mut self.kind, SymKind::Opaque(String::new())) {
            SymKind::Member { of, .. } => let_go([of]),
            SymKind::Call { of, args, named } => {
                let_go(
                    args.into_iter()
                        .chain(named.into_iter().map(|(_, v)| v))
                        .chain([of]),
                );
            }
            _ => {}
        }
    }
}

impl Func {
    pub fn prop(&self, name: &str) -> Option<Val> {
        find(&self.props.borrow(), name)
    }
}

impl MapVal {
    pub fn get(&self, key: &str) -> Option<Val> {
        find(&self.items.borrow(), key)
    }

    pub fn set(&self, key: &str, val: Val) {
        put(&mut self.items.borrow_mut(), key, val);
    }
}

impl Scope {
    pub fn new(parent: Option<Rc<Scope>>, module: usize) -> Rc<Scope> {
        Rc::new(Scope {
            vars: RefCell::new(HashMap::new()),
            parent,
            module,
        })
    }

    pub fn declare(&self, name: &str, val: Val) {
        self.vars.borrow_mut().insert(name.to_owned(), val);
    }

    pub fn get(&self, name: &str) -> Option<Val> {
        if let Some(val) = self.vars.borrow().get(name) {
            return Some(val.clone());
        }
        let mut at = self.parent.clone();
        while let Some(scope) = at {
            if let Some(val) = scope.vars.borrow().get(name) {
                return Some(val.clone());
            }
            at = scope.parent.clone();
        }
        None
    }

    /// Change a variable where it was declared. False when it was not.
    pub fn assign(&self, name: &str, val: Val) -> bool {
        if let Some(slot) = self.vars.borrow_mut().get_mut(name) {
            *slot = val;
            return true;
        }
        let mut at = self.parent.clone();
        while let Some(scope) = at {
            if let Some(slot) = scope.vars.borrow_mut().get_mut(name) {
                *slot = val;
                return true;
            }
            at = scope.parent.clone();
        }
        false
    }
}

impl Class {
    pub fn method(&self, name: &str) -> Option<Rc<Func>> {
        self.methods
            .borrow()
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, f)| Rc::clone(f))
    }

    pub fn fixed(&self, name: &str) -> Option<Val> {
        find(&self.statics.borrow(), name)
    }

    /// The class and its bases that are in the repository, nearest first.
    pub fn line_up(self: &Rc<Self>) -> Vec<Rc<Class>> {
        let mut out = vec![Rc::clone(self)];
        out.extend(self.above().iter().cloned());
        out
    }

    fn above(self: &Rc<Self>) -> &[Rc<Class>] {
        self.above.get_or_init(|| self.find_above())
    }

    fn find_above(self: &Rc<Self>) -> Vec<Rc<Class>> {
        let mut out: Vec<Rc<Class>> = vec![Rc::clone(self)];
        let mut at = 0;
        while at < out.len() && out.len() < 64 {
            let bases = out[at].bases.clone();
            for base in bases {
                if let Val::Class(class) = base {
                    if !out.iter().any(|c| Rc::ptr_eq(c, &class)) {
                        out.push(class);
                    }
                }
            }
            at += 1;
        }
        out.remove(0);
        out
    }

    /// A method of the class or of a base.
    pub fn find_method(self: &Rc<Self>, name: &str) -> Option<Rc<Func>> {
        self.method(name)
            .or_else(|| self.above().iter().find_map(|c| c.method(name)))
    }

    pub fn find_fixed(self: &Rc<Self>, name: &str) -> Option<Val> {
        self.fixed(name)
            .or_else(|| self.above().iter().find_map(|c| c.fixed(name)))
    }

    /// Names of the library classes this one is built on, at any depth.
    pub fn outside_bases(self: &Rc<Self>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for class in self.line_up() {
            for base in &class.bases {
                let named = base.ext_name().or_else(|| base.origin());
                if let Some((pkg, name)) = named {
                    out.push((pkg.to_owned(), name));
                }
            }
        }
        out
    }
}

/// The same function with its this.
pub(crate) fn bind(func: &Rc<Func>, this: Val) -> Val {
    Val::Func(Rc::new(Func {
        name: func.name.clone(),
        nd: func.nd.clone(),
        scope: Rc::clone(&func.scope),
        this: Some(this),
        owner: func.owner.clone(),
        module: func.module,
        decorators: func.decorators.clone(),
        props: RefCell::new(func.props.borrow().clone()),
    }))
}

pub(crate) fn find(items: &[(String, Val)], key: &str) -> Option<Val> {
    items
        .iter()
        .rev()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

pub(crate) fn put(items: &mut Vec<(String, Val)>, key: &str, val: Val) {
    if let Some(slot) = items.iter_mut().find(|(k, _)| k == key) {
        slot.1 = val;
    } else {
        items.push((key.to_owned(), val));
    }
}

/// Text fit for one line of a remark.
pub(crate) fn short(text: &str) -> String {
    // The text may be the code of half a file; only its start is looked at.
    let start = text
        .char_indices()
        .nth(4_000)
        .map_or(text, |(i, _)| &text[..i]);
    let line: String = start.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= 160 {
        return line;
    }
    let cut: String = line.chars().take(157).collect();
    format!("{cut}...")
}
