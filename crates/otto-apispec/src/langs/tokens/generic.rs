//! Routes of frameworks nobody listed, by the shapes most of them share: a call
//! with a path and a function, an attribute with a path, a table of routes.

use std::collections::HashSet;
use std::rc::Rc;

use super::eval::join;
use super::out::{text_of, Locals};
use super::syn::{Arg, Attr, Func, Program, E, X};

/// A route found by its shape.
pub(crate) struct Raw {
    /// Empty for any method.
    pub methods: Vec<String>,
    pub path: String,
    pub file: u32,
    pub line: u32,
    pub handler: Option<Rc<Func>>,
    pub name: String,
}

const GROUPS: &[&str] = &[
    "group",
    "scope",
    "prefix",
    "nest",
    "namespace",
    "route",
    "path",
    "mount",
    "context",
    "grouped",
    "with_prefix",
    "section",
    "subrouter",
];
const ROUTES: &[&str] = &[
    "route",
    "add_route",
    "addroute",
    "handle",
    "handle_func",
    "handlefunc",
    "any",
    "all",
    "map",
    "on",
    "register",
    "add",
    "match",
    "register_handler",
    "registerhandler",
    "add_handler",
    "addhandler",
    "add_endpoint",
    "endpoint",
    "bind",
    "request",
];

pub(crate) fn method_name(word: &str) -> Option<String> {
    let lower = word
        .trim_start_matches(['.', '_'])
        .trim_end_matches('_')
        .to_ascii_lowercase();
    let short = lower
        .strip_prefix("http_")
        .or_else(|| lower.strip_prefix("add_"))
        .or_else(|| lower.strip_prefix("route_"))
        .unwrap_or(&lower);
    let short = short.strip_suffix("mapping").unwrap_or(short);
    match short {
        "get" | "post" | "put" | "delete" | "patch" | "head" | "options" => {
            Some(short.to_uppercase())
        }
        "del" => Some("DELETE".to_owned()),
        _ => None,
    }
}

/// Whether a call goes out to another server: `connection.post("/x", ..)`.
fn outgoing(base: &X) -> bool {
    let whole = match &base.e {
        E::Call(f, _) => f.path(),
        _ => base.path(),
    };
    let whole = whole.unwrap_or_default().to_ascii_lowercase();
    let last = whole.rsplit('.').next().unwrap_or("");
    ["connection", "client", "faraday"]
        .iter()
        .any(|end| last.ends_with(end))
}

struct Finder<'p> {
    p: &'p Program,
    out: Vec<Raw>,
    seen: HashSet<(u32, u32, String)>,
}

/// Every route of the files that `skip` does not name.
pub(crate) fn find(p: &Program, skip: &dyn Fn(u32) -> bool) -> Vec<Raw> {
    let mut f = Finder {
        p,
        out: Vec::new(),
        seen: HashSet::new(),
    };
    for func in &p.funcs {
        if skip(func.file) {
            continue;
        }
        f.attributes(func);
        let l = Locals::of(func);
        for x in func.body().iter() {
            f.visit(x, "", &l, 0);
        }
    }
    for (file, x) in &p.top {
        if !skip(*file) {
            f.visit(x, "", &at(*file), 0);
        }
    }
    let mut globals: Vec<_> = p.globals.values().flatten().collect();
    globals.sort_by_key(|g| (g.file, Rc::clone(&g.name)));
    for g in globals {
        if let (Some(x), false) = (&g.value, skip(g.file)) {
            f.visit(x, "", &at(g.file), 0);
        }
    }
    f.out
}

fn at(file: u32) -> Locals {
    Locals {
        file,
        ..Locals::default()
    }
}

impl Finder<'_> {
    fn add(&mut self, raw: Raw) {
        if self.seen.insert((raw.file, raw.line, raw.path.clone())) {
            self.out.push(raw);
        }
    }

    fn attributes(&mut self, f: &Rc<Func>) {
        let path_in = |a: &Attr| {
            a.args
                .iter()
                .find_map(|t| t.text().filter(|s| s.starts_with('/')))
                .map(str::to_owned)
        };
        let prefix = f
            .owner
            .as_deref()
            .and_then(|o| self.p.types.get(o))
            .into_iter()
            .flatten()
            .find_map(|t| t.attrs.iter().find_map(path_in))
            .unwrap_or_default();
        for a in &f.attrs {
            let own = method_name(a.last());
            let route = matches!(
                a.last().to_ascii_lowercase().as_str(),
                "route" | "handler" | "endpoint" | "requestmapping" | "api" | "http"
            );
            if own.is_none() && !route {
                continue;
            }
            let Some(path) = path_in(a) else { continue };
            let mut methods: Vec<String> = own.into_iter().collect();
            if methods.is_empty() {
                let mut words = Vec::new();
                words_in(&a.args, &mut words);
                methods.extend(words.iter().filter_map(|w| method_name(w)));
            }
            self.add(Raw {
                methods,
                path: join(&prefix, &path),
                file: f.file,
                line: a.line,
                handler: Some(Rc::clone(f)),
                name: f.title(),
            });
        }
    }

    fn visit(&mut self, x: &X, prefix: &str, l: &Locals, depth: u32) {
        if depth > 10_000 {
            return;
        }
        match &x.e {
            E::Call(f, args) => {
                if self.call(x, f, args, prefix, l, depth) {
                    return;
                }
            }
            E::Tuple(items) | E::List(items) => self.row(items, x.line, prefix, l),
            E::Make(_, fields) => {
                let items: Vec<X> = fields.iter().map(|(_, v)| Rc::clone(v)).collect();
                self.row(&items, x.line, prefix, l);
            }
            E::Map(pairs) => {
                let items: Vec<X> = pairs.iter().map(|(_, v)| Rc::clone(v)).collect();
                self.row(&items, x.line, prefix, l);
            }
            _ => {}
        }
        for part in x.parts() {
            self.visit(&part, prefix, l, depth + 1);
        }
    }

    /// Whether everything inside was dealt with.
    fn call(&mut self, x: &X, f: &X, args: &[Arg], prefix: &str, l: &Locals, depth: u32) -> bool {
        let (base, name) = match &f.e {
            E::Dot(base, name, _) => (base.clone(), name.to_string()),
            E::Name(parts, _) => (
                None,
                parts.last().map(|n| n.to_string()).unwrap_or_default(),
            ),
            _ => return false,
        };
        let path = args.iter().take(3).enumerate().find_map(|(i, a)| {
            let text = text_of(self.p, &a.v, l)?;
            text.starts_with('/').then_some((i, text))
        });
        let Some((i, path)) = path else { return false };
        if base.as_ref().is_some_and(outgoing) {
            return false;
        }
        let lower = name.to_ascii_lowercase();
        let own = method_name(&name);
        let handler = args[i + 1..]
            .iter()
            .rev()
            .find_map(|a| self.handler(&a.v, l, 0));
        let whole = join(prefix, &path);
        if own.is_none() && GROUPS.contains(&lower.as_str()) {
            if let Some((Some(inner), _)) = &handler {
                let before = self.out.len();
                if inner.name.is_empty() {
                    for x in inner.body().iter() {
                        self.visit(x, &whole, l, depth + 1);
                    }
                }
                if self.out.len() > before {
                    if let Some(base) = base {
                        self.visit(&base, prefix, l, depth + 1);
                    }
                    return true;
                }
            }
        }
        if own.is_none() && !ROUTES.contains(&lower.as_str()) {
            return false;
        }
        let Some((func, title)) = handler else {
            return false;
        };
        let mut methods: Vec<String> = own.into_iter().collect();
        if methods.is_empty() {
            for (j, a) in args.iter().enumerate() {
                if j == i || matches!(a.v.e, E::Fun(_)) {
                    continue;
                }
                let word = text_of(self.p, &a.v, l).or_else(|| a.v.path());
                let word = word.as_deref().and_then(|w| w.rsplit('.').next());
                methods.extend(word.and_then(method_name));
            }
        }
        self.add(Raw {
            methods,
            path: whole,
            file: l.file,
            line: x.line,
            handler: func,
            name: title,
        });
        false
    }

    /// A row of a table: a method, a path and a function in any order.
    fn row(&mut self, items: &[X], line: u32, prefix: &str, l: &Locals) {
        if items.len() < 2 || items.len() > 8 {
            return;
        }
        let mut path = None;
        let mut methods = Vec::new();
        let mut handler = None;
        for item in items {
            if let Some(s) = text_of(self.p, item, l) {
                if s.starts_with('/') && path.is_none() {
                    path = Some(s);
                    continue;
                }
                methods.extend(method_name(&s));
                continue;
            }
            let word = item.path();
            let word = word.as_deref().and_then(|w| w.rsplit('.').next());
            match word.and_then(method_name) {
                Some(m) if !matches!(item.e, E::Fun(_)) => methods.push(m),
                _ => handler = handler.or_else(|| self.handler(item, l, 0)),
            }
        }
        if let (Some(path), false, Some((func, name))) = (path, methods.is_empty(), handler) {
            self.add(Raw {
                methods,
                path: join(prefix, &path),
                file: l.file,
                line,
                handler: func,
                name,
            });
        }
    }

    /// The function an argument stands for, also behind a wrapper.
    fn handler(&self, x: &X, l: &Locals, depth: u32) -> Option<(Option<Rc<Func>>, String)> {
        if depth > 3 {
            return None;
        }
        match &x.e {
            E::Fun(f) => Some((Some(Rc::clone(f)), f.name.to_string())),
            E::Name(..) | E::Dot(Some(_), ..) => {
                let path = x.path()?;
                let parts: Vec<Rc<str>> = path.split('.').map(Rc::from).collect();
                let parts = self.p.expand(l.file, &parts);
                let f = self.p.find(&parts, l.file)?;
                Some((Some(Rc::clone(f)), f.title()))
            }
            E::Call(_, args) => args.iter().find_map(|a| self.handler(&a.v, l, depth + 1)),
            _ => None,
        }
    }
}

fn words_in(toks: &[super::lex::Tok], out: &mut Vec<String>) {
    for t in toks {
        if t.id().is_some() || t.text().is_some() {
            out.push(t.s.to_string());
        }
        words_in(t.kids(), out);
    }
}
