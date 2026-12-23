//! Paths a program keeps in a table of its own, with what serves each of them.

use std::rc::Rc;

use super::decls::made;
use crate::langs::tokens::prune::is_path;
use crate::langs::tokens::scan::called;
use crate::langs::tokens::syn::{walk, walk_all, Func, Program, E, X};

/// One path of a table.
pub(super) struct Entry {
    pub path: String,
    pub class: Option<String>,
    pub file: u32,
    pub line: u32,
}

fn last_name(x: &X) -> Option<Rc<str>> {
    match &x.e {
        E::Name(parts, _) => parts.last().cloned(),
        E::Dot(_, name, _) => Some(Rc::clone(name)),
        _ => None,
    }
}

/// The table a function looks the address of the request up in.
/// `handed` is set for one that gets the address and not the request.
pub(super) fn name(f: &Func, handed: bool) -> Option<Rc<str>> {
    let given = |n: &Rc<str>| handed && f.params.iter().any(|p| p.names.contains(n));
    let mut found = None;
    walk_all(&f.body(), &mut |x| {
        let (on, args) = match (&x.e, called(x)) {
            (E::Index(on, args), _) => (Some(on), &args[..]),
            (_, Some((on, "find" | "at" | "count" | "contains", _, args))) => (on, args),
            _ => return,
        };
        let by_path = args.first().is_some_and(|a| {
            let mut hit = false;
            walk(&a.v, &mut |x| {
                let name = last_name(x);
                hit |= is_path(x) || name.as_ref().is_some_and(given);
                let name = name.map(|n| n.to_ascii_lowercase());
                hit |= name.is_some_and(|n| matches!(&*n, "geturi" | "getpath" | "uri" | "path"));
            });
            hit
        });
        if by_path && found.is_none() {
            found = on.and_then(last_name);
        }
    });
    found
}

/// What the program puts into a table: `t[path] = x`, `t.emplace(path, x)`, a
/// list of pairs, or any of these in a function that gets the path.
pub(super) fn entries(p: &Program, table: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut add = |file: u32, line: u32, key: &X, value: Option<&X>| {
        if let E::Str(path) = &key.e {
            out.push(Entry {
                path: path.to_string(),
                class: value.and_then(class_in),
                file,
                line,
            });
        }
    };
    for f in p.funcs.iter().filter(|f| !f.src.is_empty()) {
        walk_all(&f.body(), &mut |x| {
            for (key, value) in put(x, table) {
                let E::Name(parts, _) = &key.e else {
                    add(f.file, x.line, &key, value.as_ref());
                    continue;
                };
                let nth = |x: &X| {
                    let name = last_name(x)?;
                    f.params.iter().position(|p| p.names.contains(&name))
                };
                let Some(at) = parts.last().and_then(|_| nth(&key)) else {
                    continue;
                };
                let with = value.as_ref().and_then(nth);
                for by in p.funcs.iter().filter(|g| !g.src.is_empty()) {
                    walk_all(&by.body(), &mut |x| {
                        let Some((_, name, _, args)) = called(x) else {
                            return;
                        };
                        if name != &*f.name || args.len() != f.params.len() {
                            return;
                        }
                        let value = with.map_or(value.as_ref(), |i| Some(&args[i].v));
                        add(by.file, x.line, &args[at].v, value);
                    });
                }
            }
        });
    }
    let fields = p.types.values().flatten().flat_map(|d| {
        let own = d.fields.iter().filter(|f| *f.name == *table);
        own.filter_map(|f| Some((d.file, f.default.clone()?)))
    });
    let globals = p.globals.get(table).into_iter().flatten();
    let globals = globals.filter_map(|g| Some((g.file, g.value.clone()?)));
    for (file, x) in fields.chain(globals) {
        for (key, value) in pairs(&x) {
            add(file, key.line, &key, value.as_ref());
        }
    }
    out.sort_by_key(|e| (e.file, e.line));
    out.dedup_by(|a, b| a.path == b.path && a.file == b.file && a.line == b.line);
    out
}

/// What one expression puts into the table.
fn put(x: &X, table: &str) -> Vec<(X, Option<X>)> {
    let is = |on: &X| last_name(on).as_deref() == Some(table);
    match &x.e {
        E::Assign(to, value) => match &to.e {
            E::Index(on, args) if is(on) => {
                let key = args.first().map(|a| Rc::clone(&a.v));
                key.map(|k| (k, Some(Rc::clone(value))))
                    .into_iter()
                    .collect()
            }
            _ if is(to) => pairs(value),
            _ => Vec::new(),
        },
        _ => match called(x) {
            Some((
                Some(on),
                "emplace" | "try_emplace" | "insert" | "insert_or_assign",
                _,
                args,
            )) if is(on) => match args {
                [one] => pair(&one.v).into_iter().collect(),
                [key, value, ..] => vec![(Rc::clone(&key.v), Some(Rc::clone(&value.v)))],
                [] => Vec::new(),
            },
            _ => Vec::new(),
        },
    }
}

fn pairs(x: &X) -> Vec<(X, Option<X>)> {
    match &x.e {
        E::List(all) | E::Tuple(all) => all.iter().filter_map(pair).collect(),
        E::Map(all) => all
            .iter()
            .map(|(k, v)| (Rc::clone(k), Some(Rc::clone(v))))
            .collect(),
        _ => Vec::new(),
    }
}

/// `{path, x}` or `make_pair(path, x)`.
fn pair(x: &X) -> Option<(X, Option<X>)> {
    let all: Vec<X> = match &x.e {
        E::List(all) | E::Tuple(all) => all.clone(),
        E::Call(_, args) => args.iter().map(|a| Rc::clone(&a.v)).collect(),
        _ => return None,
    };
    Some((Rc::clone(all.first()?), all.get(1).cloned()))
}

/// The class a value makes or names.
fn class_in(x: &X) -> Option<String> {
    let mut found = None;
    walk(x, &mut |x| {
        let name = match &x.e {
            E::Str(s) => s.rsplit("::").next().map(str::to_owned),
            E::Fun(f) => made(&f.body()),
            E::Make(Some(ty), _) => Some(ty.name.clone()),
            E::Name(parts, gens) => match gens.first() {
                Some(ty) => Some(ty.name.clone()),
                None => parts.last().map(ToString::to_string),
            },
            _ => None,
        };
        if found.is_none() {
            found = name;
        }
    });
    found
}

/// The class that handles requests: the given one, or what a factory makes. A
/// factory may be chosen by a name that is not its own.
pub(super) fn handler(p: &Program, class: &str) -> Option<String> {
    let serves = |c: &str| p.method(c, "handleRequest").is_some();
    if serves(class) {
        return Some(class.to_owned());
    }
    let class = if p.types.contains_key(class) {
        class.to_owned()
    } else {
        chosen(p, class)?
    };
    p.funcs
        .iter()
        .filter(|f| f.owner.as_deref() == Some(&*class))
        .filter_map(|f| made(&f.body()))
        .find(|c| serves(c))
}

/// What is made where something is compared with this name:
/// `if (name == "users") factory = new UserFactory();`
fn chosen(p: &Program, name: &str) -> Option<String> {
    let mut found = None;
    for f in p.funcs.iter().filter(|f| !f.src.is_empty()) {
        walk_all(&f.body(), &mut |x| {
            let E::Branch(_, arms) = &x.e else { return };
            for arm in arms {
                let texts = arm
                    .pat
                    .iter()
                    .flat_map(|t| std::iter::once(t).chain(t.kids()));
                let mut texts = texts.filter_map(|t| t.text());
                if found.is_none() && texts.any(|s| s.rsplit("::").next() == Some(name)) {
                    found = made(&arm.body).or_else(|| new_in(&arm.body));
                }
            }
        });
    }
    found.filter(|c| p.types.contains_key(c.as_str()))
}

/// The class of the first object that is made and kept.
fn new_in(body: &[X]) -> Option<String> {
    let mut found = None;
    walk_all(body, &mut |x| {
        if let (E::Assign(_, v), None) = (&x.e, &found) {
            found = class_in(v);
        }
    });
    found
}

/// What a variable of this body was made as.
pub(super) fn set_to(body: &[X], name: &str) -> Option<String> {
    let mut found = None;
    walk_all(body, &mut |x| {
        if let (E::Let(names, _, Some(v)), None) = (&x.e, &found) {
            if names.iter().any(|n| **n == *name) {
                found = class_in(v);
            }
        }
    });
    found
}

/// The methods a class answers when its base class hands each one to a method of
/// its own. One that only the base class has, to say that it is not there, is
/// not answered.
pub(super) fn answered(p: &Program, class: &str, handle: &Func) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut handed = false;
    walk_all(&handle.body(), &mut |x| {
        let E::Branch(_, arms) = &x.e else { return };
        for arm in arms {
            let methods = super::body::arm_methods(&arm.pat);
            let mut to = None;
            walk_all(&arm.body, &mut |x| {
                if let (Some((_, name, _, _)), None) = (called(x), &to) {
                    to = p.method(class, name);
                }
            });
            let refused = to.is_some_and(|f| f.owner.as_deref() != Some(class) && refuses(f));
            handed |= to.is_some();
            for m in methods.into_iter().filter(|_| !refused && to.is_some()) {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
        }
    });
    if handed {
        out
    } else {
        Vec::new()
    }
}

/// Whether a function only says that a method is not there.
fn refuses(f: &Func) -> bool {
    let mut hit = false;
    walk_all(&f.body(), &mut |x| {
        hit |= match &x.e {
            E::Num(n) => matches!(n, 405 | 501),
            E::Name(parts, _) => parts
                .last()
                .is_some_and(|n| n.contains("NOT_IMPLEMENTED") || n.contains("METHOD_NOT_ALLOWED")),
            _ => false,
        };
    });
    hit
}

/// Whether every status a function of the C++ REST SDK answers says so.
pub(super) fn only_refuses(f: &Func) -> bool {
    let mut all = Vec::new();
    walk_all(&f.body(), &mut |x| {
        if let E::Name(parts, _) = &x.e {
            if let [.., of, last] = &parts[..] {
                if &**of == "status_codes" {
                    all.push(matches!(&**last, "NotImplemented" | "MethodNotAllowed"));
                }
            }
        }
    });
    !all.is_empty() && all.iter().all(|no| *no)
}
