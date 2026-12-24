//! What modules and functions of the program add to an application: `register`,
//! `include` with `included do`, `def self.pages(at)` and the block it is given.

use std::rc::Rc;

use super::parse::{ask, block_of, labelled, plain, Ruby};
use super::routes::{labels, text};
use crate::langs::tokens::out::Locals;
use crate::langs::tokens::syn::{Arg, Ex, Func, E, X};

/// Statements that stand elsewhere, with a name that tells them apart.
pub(super) struct More {
    pub name: String,
    pub body: Vec<X>,
    pub l: Locals,
}

/// The block of a call, also one that is handed on: `get path, &block`.
pub(super) fn handed(r: &Ruby, args: &[Arg], class: &str, l: &Locals) -> Option<Rc<Func>> {
    if let Some(f) = block_of(args) {
        return Some(Rc::clone(f));
    }
    let x = labelled(args, "&")?;
    // `&method(:show)`
    if let Some((None, "method", args)) = ask(x) {
        let name = plain(args).next().and_then(|x| text(r, x, l))?;
        let own = r.method(class, &name);
        return own.or_else(|| r.p.named(&name).next()).cloned();
    }
    match &value(x, l)?.e {
        E::Fun(f) => Some(Rc::clone(f)),
        _ => None,
    }
}

/// What a name stands for here.
fn value(x: &X, l: &Locals) -> Option<X> {
    let name = match (&x.e, ask(x)) {
        (E::Name(parts, _), _) if parts.len() == 1 => Rc::clone(&parts[0]),
        (_, Some((None, name, []))) => Rc::from(name),
        _ => return None,
    };
    l.vars.get(&name)?.1.clone()
}

/// The names of the class and of those above it.
fn above(r: &Ruby, class: &str) -> Vec<String> {
    let mut out = vec![class.to_owned()];
    while out.len() < 10 {
        let last = &out[out.len() - 1];
        let parent = r.parts(last).find_map(|c| c.parent.clone());
        match parent.and_then(|p| r.class(&p, last)) {
            Some(c) if !out.contains(&c.name) => out.push(c.name.clone()),
            _ => break,
        }
    }
    out
}

/// The statements a line stands for. `modules` are those the application took
/// in; a line that takes one in adds it.
pub(super) fn more(
    r: &Ruby,
    class: &str,
    modules: &mut Vec<String>,
    x: &X,
    l: &Locals,
) -> Vec<More> {
    let Some((on, name, args)) = ask(x) else {
        return Vec::new();
    };
    let hook = match name {
        "register" => "registered",
        "include" => "included",
        "extend" => "extended",
        "prepend" => "prepended",
        _ => return called(r, class, modules, (on, name, args), l),
    };
    let mut out = Vec::new();
    for path in plain(args).filter_map(|x| x.path()) {
        let Some(module) = r.class(&path, class).map(|c| c.name.clone()) else {
            continue;
        };
        if name != "include" && !modules.contains(&module) {
            modules.push(module.clone());
        }
        if let Some(f) = r.method(&module, hook) {
            out.push(More {
                name: format!("{module}.{hook}"),
                body: f.body().to_vec(),
                l: at(f.file),
            });
        }
        // `included do .. end` of a concern.
        for part in r.parts(&module) {
            for x in &part.body {
                if let Some((None, "included" | "prepended", args)) = ask(x) {
                    out.extend(block_of(args).map(|f| More {
                        name: format!("{module} {}", x.line),
                        body: f.body().to_vec(),
                        l: at(part.file),
                    }));
                }
            }
        }
    }
    out
}

fn at(file: u32) -> Locals {
    Locals {
        file,
        ..Locals::default()
    }
}

/// A call of a function of the program, or of the block it was given.
fn called(
    r: &Ruby,
    class: &str,
    modules: &[String],
    (on, name, args): (Option<&X>, &str, &[Arg]),
    l: &Locals,
) -> Vec<More> {
    let ready = |x: &X| match text(r, x, l) {
        Some(t) => Rc::new(Ex {
            e: E::Str(Rc::from(t.as_str())),
            line: x.line,
        }),
        None => value(x, l).unwrap_or_else(|| Rc::clone(x)),
    };
    // `yield`, `block.call`, `base.class_eval do`
    let given = match (on, name) {
        (None, "yield") => l.vars.get("yield").and_then(|(_, v)| v.clone()),
        (Some(on), "call") => value(on, l),
        (_, "class_eval" | "instance_eval" | "class_exec" | "instance_exec") => {
            handed(r, args, class, l).map(|f| {
                let line = f.line;
                Rc::new(Ex { e: E::Fun(f), line })
            })
        }
        _ => None,
    };
    if let Some(E::Fun(f)) = given.as_deref().map(|x| &x.e) {
        let mut inner = l.clone();
        for (prm, v) in f.params.iter().zip(plain(args)) {
            inner
                .vars
                .insert(Rc::from(prm.name()), (None, Some(ready(v))));
        }
        return vec![More {
            name: format!("block {}", f.line),
            body: f.body().to_vec(),
            l: inner,
        }];
    }
    let own = on.is_none_or(|on| on.path().is_some_and(|p| p == "self"));
    if !own {
        return Vec::new();
    }
    let owners = above(r, class);
    let owners = owners.iter().chain(modules.iter());
    let f = owners
        .filter(|o| !o.is_empty())
        .find_map(|o| r.method(o, name))
        .or_else(|| r.p.func(None, name, l.file).filter(|f| f.owner.is_none()));
    let Some(f) = f else {
        return Vec::new();
    };
    let mut inner = at(f.file);
    let mut left = f.params.iter();
    for (prm, v) in left.by_ref().zip(plain(args)) {
        inner
            .vars
            .insert(Rc::from(prm.name()), (None, Some(ready(v))));
    }
    for (name, v) in labels(args).filter(|(name, _)| *name != "do") {
        inner.vars.insert(Rc::from(name), (None, Some(ready(v))));
    }
    if let Some(block) = handed(r, args, class, l) {
        let line = block.line;
        let block = Rc::new(Ex {
            e: E::Fun(block),
            line,
        });
        let last = f.params.last().map(|p| p.name().to_owned());
        let names = last
            .into_iter()
            .filter(|n| !inner.vars.contains_key(n.as_str()));
        for name in names.chain(["yield".to_owned()]).collect::<Vec<_>>() {
            inner
                .vars
                .insert(Rc::from(name.as_str()), (None, Some(Rc::clone(&block))));
        }
    }
    vec![More {
        name: f.title(),
        body: f.body().to_vec(),
        l: inner,
    }]
}
