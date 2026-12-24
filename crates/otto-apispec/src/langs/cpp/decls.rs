//! Routes that C++ frameworks declare in classes, configuration files and
//! comparisons instead of calls to a router.

use std::rc::Rc;

use super::body::carries;
use super::host::{filters, is_plain, regex_path, CppHost, PATTERN};
use super::table;
use super::text_tokens;
use crate::langs::tokens::eval::{Interp, Route};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::{show, split, Dialect, Tok, K};
use crate::langs::tokens::out::{text_of, Locals};
use crate::langs::tokens::parse::expr;
use crate::langs::tokens::prune::is_path;
use crate::langs::tokens::syn::{walk_all, Arm, Func, Kind, Program, Ty, TypeDecl, E, X};
use crate::langs::tokens::value::{source, V};

pub(super) const RUN_TIME: &str = "The path of this route is only known at run time.";

/// Classes in the order they are written.
pub(super) fn classes(p: &Program) -> Vec<Rc<TypeDecl>> {
    let mut all: Vec<Rc<TypeDecl>> = p.types.values().flatten().cloned().collect();
    all.sort_by_key(|d| (d.file, d.line));
    all
}

/// The namespace something was declared in.
fn space(mods: &[Rc<str>]) -> &str {
    mods.iter()
        .find_map(|m| m.strip_prefix("in:"))
        .unwrap_or("")
}

/// The class a name stands for. Several namespaces may each have one of that
/// name, so what stands in front of it decides, then what is nearest.
pub(super) fn class_at(p: &Program, of: &Ty, file: u32) -> Option<Rc<TypeDecl>> {
    let before = of.path.rsplit_once('.').map_or("", |(before, _)| before);
    let all = p.types.get(of.name.as_str())?;
    let fits = |d: &&Rc<TypeDecl>| {
        let at = space(&d.mods);
        d.kind == Kind::Struct
            && at
                .strip_suffix(before)
                .is_some_and(|rest| before.is_empty() || rest.is_empty() || rest.ends_with('.'))
    };
    let mut found = all.iter().filter(fits);
    match (found.next(), found.next()) {
        (Some(one), None) => Some(Rc::clone(one)),
        _ => p.decl(&of.name, file).cloned(),
    }
}

/// A method of exactly this class, or else of what it extends.
pub(super) fn method_of(p: &Program, d: &TypeDecl, name: &str) -> Option<Rc<Func>> {
    let own = p
        .named(name)
        .filter(|f| f.owner.as_deref() == Some(&*d.name) && space(&f.mods) == space(&d.mods))
        .find(|f| !f.src.is_empty());
    // The code may stand in a file that opens the namespace with `using`.
    own.or_else(|| p.method(&d.name, name)).cloned()
}

/// The routes of Drogon controllers: `METHOD_ADD`, `ADD_METHOD_TO`,
/// `PATH_ADD` and their relatives.
pub(super) fn drogon(it: &mut Interp<'_>, host: &CppHost) {
    for d in classes(it.p) {
        let controller = d.supers.iter().any(|s| {
            s.name.starts_with("Http") && s.name.contains("Controller")
                || s.name.starts_with("WebSocketController")
        });
        if !controller {
            continue;
        }
        let node = host.one(it, "drogon");
        for (i, t) in d.src.iter().enumerate() {
            let Some(word) = t.id() else { continue };
            let Some(g) = d.src.get(i + 1).filter(|g| g.group("(")) else {
                continue;
            };
            let args = split(g.kids(), ",");
            // Where the path is, and whether the class gives a prefix.
            let (at, prefixed, regex, socket) = match word {
                "METHOD_ADD" => (1, true, false, false),
                "ADD_METHOD_TO" => (1, false, false, false),
                "ADD_METHOD_VIA_REGEX" => (1, false, true, false),
                "PATH_ADD" => (0, false, false, false),
                "WS_PATH_ADD" => (0, false, false, true),
                "WS_ADD_PATH_VIA_REGEX" => (0, false, true, true),
                _ => continue,
            };
            let stated = args.get(at).and_then(|a| text_tokens(it.p, d.file, a));
            let mut path = match (stated, args.get(at)) {
                (Some(path), _) => Ok(path),
                (None, Some(a)) => Err(show(a)),
                (None, None) => Ok(String::new()),
            };
            if regex && path.as_ref().is_ok_and(|p| is_plain(p)) {
                path = regex_path(path);
            } else if regex {
                let shown = path.unwrap_or_else(|e| e);
                it.look(d.file, t.line, format!("{shown} ({})", d.name), PATTERN);
                continue;
            }
            if prefixed {
                let space = d
                    .mods
                    .iter()
                    .find_map(|m| m.strip_prefix("in:"))
                    .unwrap_or("");
                let mut whole: Vec<&str> = space.split('.').filter(|s| !s.is_empty()).collect();
                whole.push(&d.name);
                let prefix = format!("/{}", whole.join("/"));
                path = path.map(|p| {
                    if p.is_empty() || p.starts_with(['/', '?']) {
                        format!("{prefix}{p}")
                    } else {
                        format!("{prefix}/{p}")
                    }
                });
            }
            let name = match (word, at) {
                (_, 1) => args
                    .first()
                    .and_then(|a| a.iter().rev().find_map(Tok::id))
                    .unwrap_or(""),
                ("PATH_ADD", _) => "asyncHandleHttpRequest",
                _ => "handleNewMessage",
            };
            let rest: Vec<X> = args
                .iter()
                .skip(at + 1)
                .map(|a| expr(Dialect::Cpp, d.file, a))
                .collect();
            let mut methods: Vec<String> = rest.iter().flat_map(super::host::methods_in).collect();
            if socket {
                methods = vec!["GET".to_owned()];
            }
            let handler = method_of(it.p, &d, name);
            let handler = handler.map_or(V::Nil, |f| it.fun(&f));
            it.route(
                node,
                Route {
                    methods,
                    path,
                    file: d.file,
                    line: t.line,
                    handler,
                    guards: rest.iter().flat_map(filters).collect(),
                    extra: if socket { V::str("socket") } else { V::Nil },
                },
            );
        }
    }
}

/// oat++ controllers nobody was seen to add to a router.
pub(super) fn controllers(it: &mut Interp<'_>, host: &CppHost) {
    for d in classes(it.p) {
        let has = it.p.is_a(&d.name, &["ApiController"])
            && it
                .p
                .methods(&d.name)
                .any(|f| f.attr(&["ENDPOINT", "ENDPOINT_ASYNC"]).is_some());
        if !has || host.added.borrow().contains(&d.name) {
            continue;
        }
        let Some(node) = it.node("oat++").node() else {
            continue;
        };
        it.nodes[node].loose = true;
        let class = it.instance(&d.name, d.file);
        // Without a call its prefix is what the constructor says by itself.
        let ctor = it.p.method(&d.name, &d.name).cloned();
        if let Some(f) = ctor {
            it.invoke(&f, None, Some(class.clone()), Vec::new());
        }
        host.controller(it, node, &class);
    }
}

/// What a condition compares the request with.
#[derive(Default)]
struct Test {
    paths: Vec<String>,
    methods: Vec<String>,
    /// Only the start of the path is compared.
    prefix: bool,
}

/// What a condition compares the path with other than a written text: named
/// constants, and what nobody knows before the program runs.
fn named_paths(p: &Program, l: &Locals, x: &X, out: &mut Vec<String>, open: &mut Option<String>) {
    match &x.e {
        E::Bin(op, a, b) if matches!(&**op, "&&" | "||") => {
            named_paths(p, l, a, out, open);
            named_paths(p, l, b, out, open);
        }
        E::Bin(op, a, b) if &**op == "==" && is_path(a) != is_path(b) => {
            let other = if is_path(a) { b } else { a };
            match text_of(p, other, l) {
                Some(t) if t.starts_with('/') => out.push(t),
                Some(_) => {}
                None if matches!(other.e, E::Call(..) | E::Name(..) | E::Dot(..)) => {
                    *open = Some(source(other));
                }
                None => {}
            }
        }
        _ => {}
    }
}

/// The variable that gets what follows a compared start of the path, as in
/// `const std::string id = path.substr(8);`.
fn rest_of_path(body: &[X]) -> Option<String> {
    let mut found = None;
    walk_all(body, &mut |x| {
        let E::Let(names, _, Some(v)) = &x.e else {
            return;
        };
        let E::Call(f, _) = &v.e else { return };
        let E::Dot(Some(on), name, _) = &f.e else {
            return;
        };
        if &**name == "substr" && is_path(on) && found.is_none() {
            found = names.first().map(ToString::to_string);
        }
    });
    found
}

fn test(pat: &[Tok]) -> Test {
    let mut out = Test::default();
    let mut about_path = false;
    test_in(pat, &mut out, &mut about_path);
    if !about_path || pat.iter().any(|t| t.is("!=")) {
        out.paths.clear();
    }
    out
}

fn test_in(pat: &[Tok], out: &mut Test, about_path: &mut bool) {
    for (i, t) in pat.iter().enumerate() {
        match t.k {
            K::G => test_in(t.kids(), out, about_path),
            K::Str if t.s.starts_with('/') => out.paths.push(t.s.to_string()),
            K::Str if i > 0 => out.methods.extend(method_name(&t.s)),
            K::Id => {
                let word = t.s.to_ascii_lowercase();
                *about_path |= [
                    "uri", "url", "path", "target", "resource", "route", "mg_match",
                ]
                .iter()
                .any(|w| word.contains(w));
                out.prefix |= [
                    "startswith",
                    "starts_with",
                    "find",
                    "compare",
                    "rfind",
                    "strncmp",
                ]
                .contains(&word.as_str());
                let verb = word
                    .strip_prefix("http_")
                    .filter(|_| t.s.starts_with("HTTP_"))
                    .and_then(method_name)
                    .or_else(|| {
                        let after = i > 0 && pat[i - 1].is("::");
                        after.then(|| method_name(&t.s)).flatten()
                    });
                out.methods.extend(verb);
            }
            _ => {}
        }
    }
}

/// A part of a function that serves one path.
pub(super) struct Part {
    pub paths: Vec<String>,
    pub methods: Vec<String>,
    pub prefix: bool,
    pub line: u32,
    pub body: Rc<Vec<X>>,
    /// What the path is compared with when that is only known at run time.
    pub open: Option<String>,
}

/// What finding the parts of a function needs to know.
struct Search<'a> {
    p: &'a Program,
    l: Locals,
    /// Whether the function is known to work on requests of a framework.
    sure: bool,
    out: Vec<Part>,
}

/// The branches of a function that compare the path of the request.
pub(super) fn parts(p: &Program, f: &Func, sure: bool) -> Vec<Part> {
    let mut s = Search {
        p,
        l: Locals::of(f),
        sure,
        out: Vec::new(),
    };
    find_parts(&mut s, &f.body(), &[], 0);
    s.out
}

fn find_parts(s: &mut Search<'_>, body: &[X], methods: &[String], depth: u32) {
    if depth > 60 {
        return;
    }
    for x in body {
        match &x.e {
            E::Branch(head, arms) => {
                for (i, arm) in arms.iter().enumerate() {
                    let head = head.as_ref().filter(|_| i == 0);
                    find_part(s, arm, head, x.line, methods, depth);
                }
            }
            E::Fun(_) => {}
            _ => find_parts(s, &x.parts(), methods, depth + 1),
        }
    }
}

fn find_part(
    s: &mut Search<'_>,
    arm: &Arm,
    head: Option<&X>,
    line: u32,
    methods: &[String],
    depth: u32,
) {
    let mut t = test(&arm.pat);
    let mut open = None;
    if let (true, Some(head)) = (t.paths.is_empty(), head) {
        named_paths(s.p, &s.l, head, &mut t.paths, &mut open);
    }
    if t.prefix && t.paths.iter().all(|p| p.ends_with('/')) {
        if let Some(name) = rest_of_path(&arm.body) {
            t.prefix = false;
            for path in &mut t.paths {
                path.push_str(&format!("{{{name}}}"));
            }
        }
    }
    let all = if t.methods.is_empty() {
        methods.to_vec()
    } else {
        t.methods
    };
    if t.paths.is_empty() && !(s.sure && open.is_some()) {
        find_parts(s, &arm.body, &all, depth + 1);
        return;
    }
    // Methods that are told apart inside.
    let mut inner: Vec<(Vec<String>, u32, Rc<Vec<X>>)> = Vec::new();
    for x in arm.body.iter() {
        if let E::Branch(_, arms) = &x.e {
            for a in arms {
                let t = test(&a.pat);
                if !t.methods.is_empty() && t.paths.is_empty() {
                    inner.push((t.methods, x.line, Rc::clone(&a.body)));
                }
            }
        }
    }
    if inner.is_empty() || !all.is_empty() {
        inner = vec![(
            all,
            arm.pat.first().map_or(line, |t| t.line),
            Rc::clone(&arm.body),
        )];
    }
    for (methods, line, body) in inner {
        s.out.push(Part {
            open: open.clone(),
            paths: t.paths.clone(),
            methods,
            prefix: t.prefix,
            line,
            body,
        });
    }
}

/// The routes of POCO factories: they look at the address and make a handler.
pub(super) fn poco(it: &mut Interp<'_>, host: &CppHost) {
    let factories: Vec<Rc<Func>> =
        it.p.named("createRequestHandler")
            .filter(|f| !f.src.is_empty())
            .cloned()
            .collect();
    for mut f in factories {
        let node = host.one(it, "poco");
        let mut all = parts(it.p, &f, true);
        let mut table = table::name(&f, false);
        // It may only hand the address to another method.
        for _ in 0..4 {
            if !all.is_empty() || table.is_some() {
                break;
            }
            let Some(next) = made(&f.body()).and_then(|n| own_method(it.p, &f, &n)) else {
                break;
            };
            f = next;
            all = parts(it.p, &f, true);
            table = table::name(&f, true);
        }
        if let (true, Some(table)) = (all.is_empty(), &table) {
            let kept = table::entries(it.p, table);
            for e in &kept {
                let class = e.class.as_deref().and_then(|c| table::handler(it.p, c));
                poco_route(
                    it,
                    node,
                    (e.file, e.line),
                    Vec::new(),
                    &e.path,
                    class.as_deref(),
                );
            }
            if kept.is_empty() {
                it.look(f.file, f.line, table.to_string(), RUN_TIME);
            }
            continue;
        }
        let none = all.is_empty();
        for part in all {
            let class = made(&part.body);
            if let Some(open) = &part.open {
                let by = class.as_deref().unwrap_or("");
                let text = format!("{} <{open}> ({by})", part.methods.join("|"));
                it.look(f.file, part.line, text.trim_start().to_owned(), RUN_TIME);
            }
            for path in &part.paths {
                if part.prefix {
                    it.look(
                        f.file,
                        part.line,
                        format!("{path}.."),
                        "Only the start of the path is compared here.",
                    );
                    continue;
                }
                let at = (f.file, part.line);
                poco_route(it, node, at, part.methods.clone(), path, class.as_deref());
            }
        }
        if none {
            // Every request goes to the same handler.
            if let Some(class) = made(&f.body()) {
                poco_route(it, node, (f.file, f.line), Vec::new(), "/*", Some(&*class));
            }
        }
    }
}

/// A function that another one of the same class calls by its name.
fn own_method(p: &Program, f: &Func, name: &str) -> Option<Rc<Func>> {
    p.named(name)
        .find(|g| !g.src.is_empty() && g.owner == f.owner && *g.name != *f.name)
        .cloned()
}

fn poco_route(
    it: &mut Interp<'_>,
    node: usize,
    at: (u32, u32),
    mut methods: Vec<String>,
    path: &str,
    class: Option<&str>,
) {
    let handler = class.and_then(|c| it.p.method(c, "handleRequest")).cloned();
    if let (true, Some(class), Some(f)) = (methods.is_empty(), class, &handler) {
        methods = table::answered(it.p, class, f);
    }
    let handler = handler.map_or(V::Nil, |f| it.fun(&f));
    it.route(
        node,
        Route {
            methods,
            path: Ok(path.to_owned()),
            file: at.0,
            line: at.1,
            handler,
            guards: Vec::new(),
            extra: V::str(class.unwrap_or("")),
        },
    );
}

/// The class of the object a body returns.
pub(super) fn made(body: &[X]) -> Option<String> {
    let mut found = None;
    walk_all(body, &mut |x| {
        let E::Return(Some(v)) = &x.e else { return };
        let name = match &v.e {
            E::Call(f, _) => match &f.e {
                E::Name(parts, gens) if parts.last().is_some_and(|l| l.starts_with("make_")) => {
                    gens.first().map(|t| t.name.clone())
                }
                E::Name(parts, _) => parts.last().map(ToString::to_string),
                _ => None,
            },
            E::Make(Some(ty), _) => Some(ty.name.clone()),
            // `return new HelloHandler;`, or a variable that was made before.
            E::Name(parts, _) => {
                let name = parts.last();
                let before = name.and_then(|n| table::set_to(body, n));
                before.or_else(|| name.map(ToString::to_string))
            }
            _ => None,
        };
        if found.is_none() {
            found = name;
        }
    });
    found
}

/// Functions that work on a request and compare its path themselves.
pub(super) fn compared(p: &Program, skip: &dyn Fn(&Func) -> bool) -> Vec<Rc<Func>> {
    p.funcs
        .iter()
        .filter(|f| !f.src.is_empty() && &*f.name != "createRequestHandler" && !skip(f))
        .filter(|f| {
            f.params.iter().any(|prm| {
                carries(&prm.ty)
                    || prm.ty.is(&[
                        "mg_http_message",
                        "http_message",
                        "MHD_Connection",
                        "evhttp_request",
                    ])
            }) || p.uses(f.file, &["mg_http_message"]) && uses(&f.src, "mg_http_message")
        })
        .filter(|f| !parts(p, f, false).is_empty())
        .cloned()
        .collect()
}

fn uses(toks: &[Tok], word: &str) -> bool {
    toks.iter().any(|t| t.is(word) || uses(t.kids(), word))
}
