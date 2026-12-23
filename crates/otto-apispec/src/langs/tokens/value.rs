//! What an expression stands for while routes are being collected.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use super::syn::{Arg, Func, Ty, BEFORE, E, X};

#[derive(Clone, Default)]
pub(crate) enum V {
    /// Not known from the code.
    #[default]
    Nil,
    Null,
    Str(Rc<str>),
    Num(i64),
    Bool(bool),
    List(Rc<Vec<V>>),
    Map(Rc<Vec<(V, V)>>),
    /// A router; an index into the interpreter's nodes.
    Node(usize),
    Fun(Rc<Func>, Env),
    /// Something a framework gives, such as a filter or a half-built route.
    Rec(Rc<Rec>),
    /// A name that stands for itself, such as `Method.GET` or a type.
    Name(Rc<str>),
    Obj(Rc<Obj>),
}

pub(crate) struct Rec {
    pub tag: &'static str,
    pub f: RefCell<BTreeMap<&'static str, V>>,
    pub file: u32,
    pub line: u32,
}

impl Rec {
    pub fn get(&self, name: &str) -> V {
        self.f.borrow().get(name).cloned().unwrap_or_default()
    }

    pub fn set(&self, name: &'static str, v: V) {
        self.f.borrow_mut().insert(name, v);
    }

    /// Add to a list field.
    pub fn push(&self, name: &'static str, v: V) {
        let mut all = self.get(name).items();
        all.push(v);
        self.set(name, V::list(all));
    }

    /// The same record with one field changed.
    pub fn with(&self, name: &'static str, v: V) -> V {
        let mut f = self.f.borrow().clone();
        f.insert(name, v);
        V::Rec(Rc::new(Rec {
            tag: self.tag,
            f: RefCell::new(f),
            file: self.file,
            line: self.line,
        }))
    }
}

/// An instance of a type of the program.
pub(crate) struct Obj {
    pub ty: Rc<str>,
    pub file: u32,
    pub f: RefCell<HashMap<Rc<str>, V>>,
}

pub(crate) type Env = Rc<Scope>;

pub(crate) struct Scope {
    pub vars: RefCell<HashMap<Rc<str>, V>>,
    pub up: Option<Env>,
    pub this: Option<V>,
    pub owner: Option<Rc<str>>,
    pub file: u32,
    pub returns: Rc<RefCell<Vec<V>>>,
}

impl Scope {
    pub fn get(&self, name: &str) -> Option<V> {
        let mut scope = self;
        loop {
            if let Some(v) = scope.vars.borrow().get(name) {
                return Some(v.clone());
            }
            scope = scope.up.as_deref()?;
        }
    }

    pub fn define(&self, name: &Rc<str>, v: V) {
        self.vars.borrow_mut().insert(Rc::clone(name), v);
    }

    /// Change a variable where it was defined.
    pub fn set(&self, name: &Rc<str>, v: V) -> bool {
        let mut scope = self;
        loop {
            if scope.vars.borrow().contains_key(name) {
                scope.define(name, v);
                return true;
            }
            match scope.up.as_deref() {
                Some(up) => scope = up,
                None => return false,
            }
        }
    }
}

/// A record that stands for the values in its field `items`.
pub(crate) const FINDER: &str = "finder";

impl V {
    pub fn str(text: &str) -> Self {
        V::Str(Rc::from(text))
    }

    pub fn list(items: Vec<V>) -> Self {
        V::List(Rc::new(items))
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            V::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, V::Nil)
    }

    pub fn node(&self) -> Option<usize> {
        match self {
            V::Node(n) => Some(*n),
            _ => None,
        }
    }

    pub fn rec(&self, tag: &str) -> Option<&Rc<Rec>> {
        match self {
            V::Rec(r) if r.tag == tag => Some(r),
            _ => None,
        }
    }

    pub fn fun(&self) -> Option<&Rc<Func>> {
        match self {
            V::Fun(f, _) => Some(f),
            _ => None,
        }
    }

    /// Its elements; a single value is a list of one, an unknown one is empty.
    pub fn items(&self) -> Vec<V> {
        match self {
            V::List(v) => v.to_vec(),
            V::Map(v) => v.iter().map(|(_, v)| v.clone()).collect(),
            V::Nil | V::Null => Vec::new(),
            V::Rec(r) if r.tag == FINDER => r.get("items").items(),
            other => vec![other.clone()],
        }
    }

    /// The field of a value written with field names.
    pub fn at(&self, name: &str) -> V {
        match self {
            V::Map(v) => v
                .iter()
                .find(|(k, _)| k.as_str() == Some(name))
                .map(|(_, v)| v.clone())
                .unwrap_or_default(),
            _ => V::Nil,
        }
    }

    /// Text of a string or number.
    pub fn text(&self) -> Option<String> {
        match self {
            V::Str(s) => Some(s.to_string()),
            V::Num(n) => Some(n.to_string()),
            V::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    }

    /// The last part of a name such as `http.Method.GET`, or a string.
    pub fn last(&self) -> Option<&str> {
        match self {
            V::Name(n) => n.rsplit('.').next(),
            V::Str(s) => Some(s),
            _ => None,
        }
    }
}

/// A call with its arguments evaluated.
pub(crate) struct Call<'a> {
    pub args: Vec<(Option<Rc<str>>, V)>,
    pub xs: &'a [Arg],
    pub gens: &'a [Ty],
    pub env: Env,
    pub line: u32,
}

impl Call<'_> {
    pub fn file(&self) -> u32 {
        self.env.file
    }

    /// The argument at a position, labels or not.
    pub fn arg(&self, i: usize) -> V {
        self.args.get(i).map(|(_, v)| v.clone()).unwrap_or_default()
    }

    pub fn named(&self, label: &str) -> Option<V> {
        self.args
            .iter()
            .find(|(l, _)| l.as_deref() == Some(label))
            .map(|(_, v)| v.clone())
    }

    /// Arguments without a label.
    pub fn plain(&self) -> Vec<V> {
        self.args
            .iter()
            .filter(|(l, _)| l.is_none())
            .map(|(_, v)| v.clone())
            .collect()
    }

    pub fn last(&self) -> V {
        self.arg(self.args.len().saturating_sub(1))
    }

    /// The argument as a path: its text, or the source that gives it.
    pub fn path(&self, i: usize) -> Path {
        match self.args.get(i) {
            Some((_, v)) => self.path_of(i, v),
            None => Ok(String::new()),
        }
    }

    pub fn path_of(&self, i: usize, v: &V) -> Path {
        match v {
            V::Str(s) => Ok(s.to_string()),
            _ => Err(self.xs.get(i).map(|a| source(&a.v)).unwrap_or_default()),
        }
    }
}

/// A path that is known, or the expression it comes from.
pub(crate) type Path = Result<String, String>;

/// An expression in short, for a remark.
pub(crate) fn source(x: &X) -> String {
    let list = |all: &[X]| all.iter().map(source).collect::<Vec<_>>().join(", ");
    let text = match &x.e {
        E::Str(s) => format!("\"{s}\""),
        E::Num(n) => n.to_string(),
        E::Cat(parts) => parts.iter().map(source).collect::<Vec<_>>().join(" + "),
        E::Name(..) | E::Dot(None, ..) => {
            let path = x.path().unwrap_or_default();
            path.trim_start_matches(BEFORE).to_owned()
        }
        E::Dot(Some(b), n, _) => format!("{}.{n}", source(b)),
        E::Call(f, args) => {
            let args: Vec<X> = args.iter().map(|a| Rc::clone(&a.v)).collect();
            format!("{}({})", source(f), list(&args))
        }
        E::Index(f, args) => {
            let args: Vec<X> = args.iter().map(|a| Rc::clone(&a.v)).collect();
            format!("{}[{}]", source(f), list(&args))
        }
        E::Macro(n, _) => format!("{n}!(..)"),
        E::Fun(_) => "{ .. }".to_owned(),
        E::List(v) | E::Tuple(v) => format!("[{}]", list(v)),
        E::Bin(op, a, b) => format!("{} {op} {}", source(a), source(b)),
        _ => "..".to_owned(),
    };
    if text.chars().count() > 160 {
        let cut: String = text.chars().take(160).collect();
        return format!("{cut}..");
    }
    text
}

/// The name of what is called or named, without arguments and later calls:
/// `Auth.bearer` for `Auth::bearer(check).strict()`.
pub(crate) fn callee(x: &X) -> String {
    let mut x = x;
    let mut best = String::new();
    loop {
        if let Some(path) = x.path() {
            best = path;
            break;
        }
        match &x.e {
            E::Call(f, _) => match &f.e {
                E::Dot(Some(base), name, _) if f.path().is_none() => {
                    best = name.to_string();
                    x = base;
                }
                _ => x = f,
            },
            E::Make(Some(ty), _) => return ty.path.clone(),
            E::Index(base, _) => x = base,
            E::Str(s) => return s.to_string(),
            _ => break,
        }
    }
    // What makes the value says nothing about it.
    for made in [
        ".new",
        ".default",
        ".init",
        ".create",
        ".build",
        ".make",
        ".middleware",
    ] {
        if let Some(short) = best.strip_suffix(made) {
            return short.to_owned();
        }
    }
    best
}
