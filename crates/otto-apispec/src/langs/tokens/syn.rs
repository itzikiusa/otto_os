//! The shared shape of a program: expressions, functions, types and files.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::lex::{first_cut, Dialect, Tok};
use super::parse;

pub(crate) type X = Rc<Ex>;
pub(crate) type Toks = Rc<[Tok]>;

#[derive(Debug)]
pub(crate) struct Ex {
    pub e: E,
    pub line: u32,
}

/// One argument of a call.
#[derive(Clone, Debug)]
pub(crate) struct Arg {
    pub label: Option<Rc<str>>,
    pub v: X,
}

/// An arm of an `if`, `match` or `switch`; the pattern of an `else` is empty.
#[derive(Debug)]
pub(crate) struct Arm {
    pub pat: Toks,
    pub body: Rc<Vec<X>>,
}

#[derive(Debug)]
pub(crate) enum E {
    Str(Rc<str>),
    /// Pieces joined into one string.
    Cat(Vec<X>),
    Num(i64),
    /// A number with a fraction; which one is never asked.
    Real,
    Bool(bool),
    Null,
    /// `a`, `a::b`, with the types given to the last part.
    Name(Vec<Rc<str>>, Vec<Ty>),
    /// A member; without a base it is a short form such as `.get`.
    Dot(Option<X>, Rc<str>, Vec<Ty>),
    Call(X, Vec<Arg>),
    Index(X, Vec<Arg>),
    Fun(Rc<Func>),
    Macro(Rc<str>, Toks),
    List(Vec<X>),
    Map(Vec<(X, X)>),
    Tuple(Vec<X>),
    /// A value written with the names of its fields.
    Make(Option<Ty>, Vec<(Rc<str>, X)>),
    Bin(Rc<str>, X, X),
    Assign(X, X),
    Not(X),
    /// A value said to be of a type.
    As(X, Ty),
    Block(Rc<Vec<X>>),
    Branch(Option<X>, Vec<Arm>),
    Loop(Vec<Rc<str>>, Option<X>, Rc<Vec<X>>),
    /// Dart's `..`: calls on the same value, each starting from [`E::It`].
    Cascade(X, Vec<X>),
    It,
    Return(Option<X>),
    Let(Vec<Rc<str>>, Option<Ty>, Option<X>),
    /// Something that says nothing about routes.
    Other(Vec<X>),
    /// Left out, because it nests too deep or goes on for too long.
    Cut,
}

/// Stands before the name of a variable that means an earlier one.
pub(crate) const BEFORE: char = '\u{1}';

impl Ex {
    /// `a::b.c` as `a.b.c`.
    pub fn path(&self) -> Option<String> {
        match &self.e {
            E::Name(parts, _) => Some(parts.join(".")),
            E::Dot(Some(base), name, _) => Some(format!("{}.{name}", base.path()?)),
            E::Dot(None, name, _) => Some(name.to_string()),
            _ => None,
        }
    }

    /// The same with other names for these variables, which stand for what
    /// they were before.
    pub fn before(x: &X, names: &HashSet<Rc<str>>) -> X {
        let go = |x: &X| Self::before(x, names);
        let all = |v: &[X]| v.iter().map(go).collect::<Vec<X>>();
        let block = |v: &Rc<Vec<X>>| Rc::new(all(v));
        let args = |v: &[Arg]| {
            v.iter()
                .map(|a| Arg {
                    label: a.label.clone(),
                    v: go(&a.v),
                })
                .collect::<Vec<Arg>>()
        };
        let mut found = false;
        walk(x, &mut |x| {
            found |= x.variable().is_some_and(|n| names.contains(n))
        });
        if !found {
            return Rc::clone(x);
        }
        let e = match &x.e {
            E::Name(parts, gens) => E::Name(
                vec![Rc::from(format!("{BEFORE}{}", parts[0]))],
                gens.clone(),
            ),
            E::Cat(v) => E::Cat(all(v)),
            E::List(v) => E::List(all(v)),
            E::Tuple(v) => E::Tuple(all(v)),
            E::Dot(b, name, gens) => E::Dot(b.as_ref().map(go), Rc::clone(name), gens.clone()),
            E::Call(f, a) => E::Call(go(f), args(a)),
            E::Index(on, a) => E::Index(go(on), args(a)),
            E::Map(v) => E::Map(v.iter().map(|(k, v)| (go(k), go(v))).collect()),
            E::Make(ty, v) => {
                let fields = v.iter().map(|(k, v)| (Rc::clone(k), go(v)));
                E::Make(ty.clone(), fields.collect())
            }
            E::Bin(op, a, b) => E::Bin(Rc::clone(op), go(a), go(b)),
            E::Assign(a, b) => E::Assign(go(a), go(b)),
            E::Not(v) => E::Not(go(v)),
            E::As(v, ty) => E::As(go(v), ty.clone()),
            E::Block(v) => E::Block(block(v)),
            E::Branch(head, arms) => {
                let arms = arms.iter().map(|a| Arm {
                    pat: Rc::clone(&a.pat),
                    body: block(&a.body),
                });
                E::Branch(head.as_ref().map(go), arms.collect())
            }
            E::Loop(own, head, body) => E::Loop(own.clone(), head.as_ref().map(go), block(body)),
            E::Cascade(on, rest) => E::Cascade(go(on), all(rest)),
            E::Return(v) => E::Return(v.as_ref().map(go)),
            E::Let(own, ty, v) => E::Let(own.clone(), ty.clone(), v.as_ref().map(go)),
            // A closure is not taken apart.
            _ => E::Other(Vec::new()),
        };
        Rc::new(Ex { e, line: x.line })
    }

    /// The name, where it is a plain one.
    pub fn variable(&self) -> Option<&Rc<str>> {
        match &self.e {
            E::Name(parts, _) if parts.len() == 1 => parts.first(),
            _ => None,
        }
    }

    /// Everything directly inside.
    pub fn parts(&self) -> Vec<X> {
        match &self.e {
            E::Cat(v) | E::List(v) | E::Tuple(v) | E::Other(v) => v.clone(),
            E::Dot(Some(b), ..) | E::Not(b) | E::As(b, _) => vec![Rc::clone(b)],
            E::Call(f, args) | E::Index(f, args) => {
                let mut out = vec![Rc::clone(f)];
                out.extend(args.iter().map(|a| Rc::clone(&a.v)));
                out
            }
            E::Fun(f) => f.body().to_vec(),
            E::Map(v) => v
                .iter()
                .flat_map(|(k, v)| [Rc::clone(k), Rc::clone(v)])
                .collect(),
            E::Make(_, v) => v.iter().map(|(_, v)| Rc::clone(v)).collect(),
            E::Bin(_, a, b) | E::Assign(a, b) => vec![Rc::clone(a), Rc::clone(b)],
            E::Block(v) => v.to_vec(),
            E::Branch(head, arms) => {
                let mut out: Vec<X> = head.iter().cloned().collect();
                out.extend(arms.iter().flat_map(|a| a.body.iter().cloned()));
                out
            }
            E::Loop(_, head, body) => {
                let mut out: Vec<X> = head.iter().cloned().collect();
                out.extend(body.iter().cloned());
                out
            }
            E::Cascade(b, rest) => {
                let mut out = vec![Rc::clone(b)];
                out.extend(rest.iter().cloned());
                out
            }
            E::Return(v) | E::Let(_, _, v) => v.iter().cloned().collect(),
            _ => Vec::new(),
        }
    }
}

/// Visit an expression and everything in it, outermost first.
pub(crate) fn walk(x: &X, seen: &mut dyn FnMut(&X)) {
    walk_at(x, seen, 0);
}

fn walk_at(x: &X, seen: &mut dyn FnMut(&X), depth: u32) {
    if depth > 10_000 {
        return;
    }
    seen(x);
    for part in x.parts() {
        walk_at(&part, seen, depth + 1);
    }
}

pub(crate) fn walk_all(body: &[X], seen: &mut dyn FnMut(&X)) {
    for x in body {
        walk(x, seen);
    }
}

/// A type as written, without references and pointers.
///
/// `[]` is a list, `{}` a map, `?` something optional, `()` a tuple, `fn` a
/// function and `!` a value or an error; everything else is a name.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ty {
    pub name: String,
    /// The name with its qualifiers, joined by dots.
    pub path: String,
    pub args: Vec<Ty>,
}

impl Ty {
    pub fn new(name: &str, args: Vec<Ty>) -> Self {
        Self {
            name: name.to_owned(),
            path: name.to_owned(),
            args,
        }
    }

    pub fn is(&self, names: &[&str]) -> bool {
        names.contains(&self.name.as_str())
    }

    pub fn arg(&self, i: usize) -> Option<&Ty> {
        self.args.get(i)
    }

    /// Itself, or what it wraps when it is one of these.
    pub fn inside(&self, names: &[&str]) -> &Ty {
        let mut ty = self;
        while ty.is(names) {
            match ty.args.first() {
                Some(inner) => ty = inner,
                None => break,
            }
        }
        ty
    }

    /// The first type with one of these names, looking into arguments.
    pub fn find(&self, names: &[&str]) -> Option<&Ty> {
        if self.is(names) {
            return Some(self);
        }
        self.args.iter().find_map(|a| a.find(names))
    }

    /// Readable and unique.
    pub fn show(&self) -> String {
        if self.args.is_empty() {
            return self.path.clone();
        }
        let args: Vec<String> = self.args.iter().map(Ty::show).collect();
        format!("{}<{}>", self.path, args.join(","))
    }
}

/// An attribute, annotation or decorator.
#[derive(Clone, Debug)]
pub(crate) struct Attr {
    /// Its name with qualifiers, joined by dots.
    pub name: String,
    pub args: Toks,
    pub line: u32,
}

impl Attr {
    /// Name without qualifiers.
    pub fn last(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Prm {
    /// The names it binds; more than one for a destructured tuple.
    pub names: Vec<Rc<str>>,
    pub label: Option<Rc<str>>,
    pub ty: Ty,
    pub attrs: Vec<Attr>,
    pub default: Option<X>,
    /// Given by name rather than by position.
    pub named: bool,
    pub required: bool,
}

impl Prm {
    pub fn name(&self) -> &str {
        self.names.last().map_or("", |n| n)
    }
}

#[derive(Debug)]
pub(crate) struct Func {
    pub name: Rc<str>,
    /// The class, struct or `impl` it belongs to.
    pub owner: Option<Rc<str>>,
    /// Names that stand for a type of the caller.
    pub generics: Vec<Rc<str>>,
    pub params: Vec<Prm>,
    pub ret: Option<Ty>,
    /// Source of the body; empty when only declared.
    pub src: Toks,
    parsed: OnceCell<Rc<Vec<X>>>,
    pub attrs: Vec<Attr>,
    pub mods: Vec<Rc<str>>,
    pub doc: Option<Rc<str>>,
    pub file: u32,
    pub line: u32,
    pub d: Dialect,
}

impl Func {
    pub fn new(d: Dialect, file: u32, line: u32, name: &str) -> Self {
        Self {
            name: Rc::from(name),
            owner: None,
            generics: Vec::new(),
            params: Vec::new(),
            ret: None,
            src: Rc::from(Vec::new()),
            parsed: OnceCell::new(),
            attrs: Vec::new(),
            mods: Vec::new(),
            doc: None,
            file,
            line,
            d,
        }
    }

    pub fn set_body(&mut self, body: Vec<X>) {
        self.parsed = OnceCell::from(Rc::new(body));
    }

    pub fn body(&self) -> Rc<Vec<X>> {
        Rc::clone(
            self.parsed
                .get_or_init(|| Rc::new(parse::block(self.d, self.file, &self.src))),
        )
    }

    pub fn has(&self, modifier: &str) -> bool {
        self.mods.iter().any(|m| &**m == modifier)
    }

    pub fn attr(&self, names: &[&str]) -> Option<&Attr> {
        self.attrs.iter().find(|a| names.contains(&a.last()))
    }

    /// A name for people: the owner with the function.
    pub fn title(&self) -> String {
        match &self.owner {
            Some(owner) if !self.name.is_empty() => format!("{owner}.{}", self.name),
            _ => self.name.to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub name: Rc<str>,
    pub ty: Ty,
    pub attrs: Vec<Attr>,
    pub mods: Vec<Rc<str>>,
    pub doc: Option<Rc<str>>,
    pub default: Option<X>,
}

#[derive(Clone, Debug)]
pub(crate) struct Variant {
    pub name: Rc<str>,
    pub attrs: Vec<Attr>,
    /// Its unnamed values.
    pub tuple: Vec<Ty>,
    pub fields: Vec<Field>,
    pub value: Option<X>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Struct,
    Enum,
    /// A trait, protocol, interface or extension.
    Open,
    Alias,
}

#[derive(Debug)]
pub(crate) struct TypeDecl {
    pub name: Rc<str>,
    pub kind: Kind,
    pub generics: Vec<Rc<str>>,
    pub supers: Vec<Ty>,
    pub fields: Vec<Field>,
    /// Unnamed fields of a tuple struct, or the target of an alias.
    pub tuple: Vec<Ty>,
    pub variants: Vec<Variant>,
    pub attrs: Vec<Attr>,
    pub mods: Vec<Rc<str>>,
    pub doc: Option<Rc<str>>,
    pub file: u32,
    pub line: u32,
    /// Everything between its braces.
    pub src: Toks,
}

impl TypeDecl {
    pub fn new(name: &str, kind: Kind, file: u32, line: u32) -> Self {
        Self {
            name: Rc::from(name),
            kind,
            generics: Vec::new(),
            supers: Vec::new(),
            fields: Vec::new(),
            tuple: Vec::new(),
            variants: Vec::new(),
            attrs: Vec::new(),
            mods: Vec::new(),
            doc: None,
            file,
            line,
            src: Rc::from(Vec::new()),
        }
    }

    pub fn extends(&self, names: &[&str]) -> bool {
        self.supers.iter().any(|s| s.is(names))
    }

    pub fn attr(&self, names: &[&str]) -> Option<&Attr> {
        self.attrs.iter().find(|a| names.contains(&a.last()))
    }
}

/// A constant or a global variable.
#[derive(Clone, Debug)]
pub(crate) struct Global {
    pub name: Rc<str>,
    pub owner: Option<Rc<str>>,
    pub ty: Option<Ty>,
    pub value: Option<X>,
    pub file: u32,
}

#[derive(Debug, Default)]
pub(crate) struct SrcFile {
    pub rel: String,
    /// Every name used in the file, to tell which framework it is written for.
    pub words: HashSet<Rc<str>>,
}

/// Imported names and what they stand for.
type Imported = HashMap<Rc<str>, Rc<[Rc<str>]>>;

/// Everything declared in the files of one language.
#[derive(Default)]
pub(crate) struct Program {
    pub files: Vec<SrcFile>,
    /// Other files that a file takes in: from where, with which word, and how
    /// they are named there.
    pub links: Vec<(u32, Rc<str>, String)>,
    pub funcs: Vec<Rc<Func>>,
    by_name: HashMap<Rc<str>, Vec<usize>>,
    /// By the last part of the owner's name, then by their own.
    by_owner: HashMap<Rc<str>, HashMap<Rc<str>, Vec<usize>>>,
    pub types: HashMap<Rc<str>, Vec<Rc<TypeDecl>>>,
    pub globals: HashMap<Rc<str>, Vec<Rc<Global>>>,
    /// Per file, what an imported name stands for.
    imports: HashMap<u32, Imported>,
    /// Modules, namespaces and folders of the program.
    modules: HashSet<String>,
    /// The folders of modules that are not called like them.
    homes: HashMap<String, String>,
    /// Expressions that run when a file is loaded.
    pub top: Vec<(u32, X)>,
    /// File and line where source nests too deep to be read.
    pub cuts: Vec<(u32, u32)>,
}

impl Program {
    pub fn add_file(&mut self, rel: &str, toks: &[Tok]) -> u32 {
        let mut words = HashSet::new();
        collect_words(toks, &mut words);
        self.files.push(SrcFile {
            rel: rel.to_owned(),
            words,
        });
        let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
        for part in stem.split('/') {
            self.add_module(part);
        }
        let file = (self.files.len() - 1) as u32;
        self.cuts.extend(first_cut(toks).map(|line| (file, line)));
        file
    }

    pub fn add_module(&mut self, name: &str) {
        self.modules.insert(name.replace('-', "_"));
    }

    /// The module `name` has its files in the folder `home`.
    pub fn add_home(&mut self, name: &str, home: &str) {
        self.add_module(name);
        self.homes.insert(name.replace('-', "_"), home.to_owned());
    }

    /// Whether a file belongs to the module `name`.
    fn within(&self, file: u32, name: &str) -> bool {
        let rel = self.rel(file);
        let home = || {
            let home = self.homes.get(last_part(name))?;
            rel.strip_prefix(home.as_str())?.strip_prefix('/')
        };
        in_module(rel, name) || home().is_some()
    }

    /// Whether `name` was imported by itself in this file.
    pub fn imported(&self, file: u32, name: &str) -> bool {
        self.imports
            .get(&file)
            .is_some_and(|i| i.contains_key(name))
    }

    /// `name` in this file means `path`.
    pub fn import(&mut self, file: u32, name: &str, path: Vec<Rc<str>>) {
        self.imports
            .entry(file)
            .or_default()
            .insert(Rc::from(name), Rc::from(path));
    }

    /// A name with its first part replaced by what it was imported from.
    pub fn expand(&self, file: u32, parts: &[Rc<str>]) -> Vec<Rc<str>> {
        let full = parts
            .first()
            .and_then(|first| self.imports.get(&file)?.get(first));
        match full {
            Some(full) => full.iter().chain(&parts[1..]).cloned().collect(),
            None => parts.to_vec(),
        }
    }

    /// Whether a path starting with this name leads into the program itself.
    pub fn local(&self, name: &str) -> bool {
        name == "crate" || self.modules.contains(name)
    }

    /// The function a full name stands for.
    pub fn find(&self, parts: &[Rc<str>], file: u32) -> Option<&Rc<Func>> {
        let (last, outer) = parts.split_last()?;
        let Some(owner) = outer.last() else {
            return self.func(None, last, file);
        };
        let exact = self.func(Some(&outer.join(".")), last, file);
        // Modules may pass on what they do not declare themselves.
        let passed = || {
            let open = self.local(&parts[0]) && !self.types.contains_key(owner);
            open.then(|| self.func(None, last, file))
                .flatten()
                .filter(|f| f.owner.is_none())
        };
        exact.or_else(passed)
    }

    pub fn add_func(&mut self, f: Func) -> Rc<Func> {
        let f = Rc::new(f);
        if let Some(owner) = &f.owner {
            self.by_owner
                .entry(Rc::from(last_part(owner)))
                .or_default()
                .entry(Rc::clone(&f.name))
                .or_default()
                .push(self.funcs.len());
        }
        self.by_name
            .entry(Rc::clone(&f.name))
            .or_default()
            .push(self.funcs.len());
        self.funcs.push(Rc::clone(&f));
        f
    }

    pub fn add_type(&mut self, t: TypeDecl) -> Rc<TypeDecl> {
        let t = Rc::new(t);
        self.types
            .entry(Rc::clone(&t.name))
            .or_default()
            .push(Rc::clone(&t));
        t
    }

    pub fn add_global(&mut self, g: Global) {
        self.globals
            .entry(Rc::clone(&g.name))
            .or_default()
            .push(Rc::new(g));
    }

    pub fn rel(&self, file: u32) -> &str {
        self.files.get(file as usize).map_or("", |f| &f.rel)
    }

    pub fn uses(&self, file: u32, words: &[&str]) -> bool {
        self.files
            .get(file as usize)
            .is_some_and(|f| words.iter().any(|w| f.words.contains(*w)))
    }

    pub fn named(&self, name: &str) -> impl Iterator<Item = &Rc<Func>> {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .filter_map(|i| self.funcs.get(*i))
    }

    pub fn methods<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = &'a Rc<Func>> + 'a {
        self.funcs
            .iter()
            .filter(move |f| f.owner.as_deref() == Some(owner))
    }

    /// The declaration a type name stands for, the nearest one when several match.
    pub fn decl(&self, name: &str, file: u32) -> Option<&Rc<TypeDecl>> {
        let full = self.imports.get(&file).and_then(|i| i.get(name));
        let (name, outer) = match full.and_then(|p| p.split_last()) {
            Some((last, outer)) if self.types.contains_key(last) => (&**last, outer),
            _ => (name, &[][..]),
        };
        let all = self.types.get(name)?;
        let real: Vec<&Rc<TypeDecl>> = all.iter().filter(|t| t.kind != Kind::Open).collect();
        let from = if real.is_empty() {
            all.iter().collect()
        } else {
            real
        };
        from.iter().copied().max_by_key(|t| {
            let rel = self.rel(t.file);
            let named = outer.iter().filter(|m| self.within(t.file, m)).count();
            nearness(rel, self.rel(file)) + 100 * named
        })
    }

    /// What another name for a type stands for, and where that is written.
    pub fn behind(&self, name: &str, file: u32) -> Option<(&Ty, u32)> {
        let mut out: Option<(&Ty, u32)> = None;
        // Names may stand for each other.
        for _ in 0..8 {
            let (name, file) = out.map_or((name, file), |(t, file)| (t.name.as_str(), file));
            match self.decl(name, file).filter(|d| d.kind == Kind::Alias) {
                Some(d) => out = Some((d.tuple.first()?, d.file)),
                None => break,
            }
        }
        out
    }

    /// The function `name`, in the best place for a caller in `file`. The
    /// qualifier is a type, a module or a file name, with those around it.
    pub fn func<'a>(
        &'a self,
        qualifier: Option<&str>,
        name: &str,
        file: u32,
    ) -> Option<&'a Rc<Func>> {
        let score = |f: &Rc<Func>| {
            let mut n = nearness(self.rel(f.file), self.rel(file));
            if let Some(q) = qualifier {
                let owned = f.owner.as_deref().is_some_and(|o| same_name(o, q));
                if owned {
                    n += 4000;
                } else if self.within(f.file, q) {
                    n += 2000;
                    let direct = q.rsplit('.').next().unwrap_or(q);
                    n += 200 * usize::from(is_module(self.rel(f.file), direct));
                    // Not the one of a type or an inner module.
                    n -= 500 * usize::from(f.owner.is_some());
                } else {
                    return None;
                }
                let outer = q.split('.').rev().skip(1);
                n += 50 * outer.filter(|m| self.within(f.file, m)).count();
            } else if f.owner.is_some() {
                n = n.saturating_sub(500);
            }
            // A definition says more than its declaration.
            Some(n * 2 + usize::from(!f.src.is_empty()))
        };
        let best = |all: &mut dyn Iterator<Item = &'a Rc<Func>>| {
            all.filter_map(|f| score(f).map(|n| (n, f)))
                .max_by_key(|(n, _)| *n)
                .map(|(_, f)| f)
        };
        if let Some(q) = qualifier {
            // A method of the type goes before everything else.
            let own = best(&mut self.owned(q, name));
            if own.is_some() || !self.modules.contains(&last_part(q).replace('-', "_")) {
                return own;
            }
        }
        best(&mut self.named(name))
    }

    /// The methods `name` of all types whose last name is that of `owner`.
    fn owned(&self, owner: &str, name: &str) -> impl Iterator<Item = &Rc<Func>> {
        self.by_owner
            .get(last_part(owner))
            .and_then(|all| all.get(name))
            .into_iter()
            .flatten()
            .filter_map(|i| self.funcs.get(*i))
    }

    /// A method, looking through the types the owner extends.
    pub fn method(&self, owner: &str, name: &str) -> Option<&Rc<Func>> {
        if !self.by_name.contains_key(name) {
            return None;
        }
        self.method_at(owner, name, &mut Vec::new())
    }

    /// `seen` holds the types that do not have it, also through what they extend.
    fn method_at(&self, owner: &str, name: &str, seen: &mut Vec<String>) -> Option<&Rc<Func>> {
        let own = self
            .owned(owner, name)
            .filter(|f| f.owner.as_deref() == Some(owner))
            .max_by_key(|f| usize::from(!f.src.is_empty()));
        if own.is_some() {
            return own;
        }
        if seen.len() > 200 || seen.iter().any(|s| s == owner) {
            return None;
        }
        seen.push(owner.to_owned());
        self.types
            .get(owner)?
            .iter()
            .flat_map(|t| t.supers.iter())
            .find_map(|s| self.method_at(&s.name, name, seen))
    }

    /// Whether a type or one it extends has a field of this name.
    pub fn has_field(&self, owner: &str, name: &str, file: u32) -> bool {
        let mut decl = self.decl(owner, file);
        for _ in 0..12 {
            let Some(d) = decl else { return false };
            if d.fields.iter().any(|f| &*f.name == name) {
                return true;
            }
            decl = d.supers.first().and_then(|s| self.decl(&s.name, d.file));
        }
        false
    }

    /// Whether a type is, or extends, one of these.
    pub fn is_a(&self, name: &str, wanted: &[&str]) -> bool {
        self.is_a_at(name, wanted, &mut Vec::new())
    }

    fn is_a_at(&self, name: &str, wanted: &[&str], seen: &mut Vec<String>) -> bool {
        if wanted.contains(&name) {
            return true;
        }
        if seen.len() > 200 || seen.iter().any(|s| s == name) {
            return false;
        }
        seen.push(name.to_owned());
        self.types.get(name).is_some_and(|all| {
            all.iter()
                .flat_map(|t| t.supers.iter())
                .any(|s| self.is_a_at(&s.name, wanted, seen))
        })
    }

    pub fn global(&self, owner: Option<&str>, name: &str, file: u32) -> Option<&Rc<Global>> {
        self.globals
            .get(name)?
            .iter()
            .filter(|g| match owner {
                Some(o) => {
                    g.owner.as_deref().is_some_and(|g| same_name(g, o)) || self.within(g.file, o)
                }
                None => true,
            })
            .max_by_key(|g| nearness(self.rel(g.file), self.rel(file)))
    }
}

fn collect_words(toks: &[Tok], out: &mut HashSet<Rc<str>>) {
    for t in toks {
        if t.id().is_some() {
            // A PHP name carries its namespace.
            for part in t.s.split('\\').filter(|p| !p.is_empty()) {
                if part.len() == t.s.len() {
                    out.insert(Rc::clone(&t.s));
                } else {
                    out.insert(Rc::from(part));
                }
            }
        }
        collect_words(t.kids(), out);
    }
}

fn last_part(name: &str) -> &str {
    name.rsplit(['.', '\\']).next().unwrap_or(name)
}

fn same_name(a: &str, b: &str) -> bool {
    last_part(a) == last_part(b)
}

/// Whether `rel` is the file or folder of a module called `name`.
fn in_module(rel: &str, name: &str) -> bool {
    let name = name.rsplit(['.', '\\']).next().unwrap_or(name);
    let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
    stem.split('/')
        .any(|part| part == name || (part.len() == name.len() && part.replace('-', "_") == name))
}

/// Whether `rel` is the main file of a module called `name`.
fn is_module(rel: &str, name: &str) -> bool {
    let stem = rel.rsplit_once('.').map_or(rel, |(s, _)| s);
    let stem = stem
        .strip_suffix("/mod")
        .or_else(|| stem.strip_suffix("/lib"))
        .unwrap_or(stem);
    stem.rsplit('/').next() == Some(name)
}

/// How close two files are: the same file, then the length of the shared folder.
fn nearness(a: &str, b: &str) -> usize {
    if a == b {
        return 1000;
    }
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}
