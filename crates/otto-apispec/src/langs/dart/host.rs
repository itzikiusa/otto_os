//! What the routers of the Dart frameworks mean.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::angel;
use crate::langs::tokens::eval::{host_guard, join, kept, packed, Guard, Host, Interp, Route};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::Tok;
use crate::langs::tokens::out::authy;
use crate::langs::tokens::syn::{walk_all, Kind, Program, Ty, E, X};
use crate::langs::tokens::value::{callee, source, Call, Path, V};

const PACKAGES: &[(&str, &[&str])] = &[
    (
        "shelf_router",
        &["package:shelf_router", "package:shelf_plus"],
    ),
    ("dart_frog", &["package:dart_frog"]),
    (
        "serverpod",
        &["package:serverpod", "package:relic", "package:relic_core"],
    ),
    (
        "conduit",
        &[
            "package:conduit",
            "package:conduit_core",
            "package:aqueduct",
        ],
    ),
    ("alfred", &["package:alfred"]),
    (
        "angel3",
        &[
            "package:angel3_framework",
            "package:angel_framework",
            "package:angel3_route",
            "package:angel_route",
        ],
    ),
];

/// Handlers a library makes that only give files.
const FILES: &[&str] = &[
    "createStaticHandler",
    "createFileHandler",
    "StaticRoute",
    "RouteStaticDirectory",
    "SpaRoute",
    "FlutterRoute",
    "FileController",
    "StaticHandler",
    "serveFile",
    "serveDirectory",
];

pub(crate) struct DartHost {
    /// The framework most files import, for those that import none.
    main: &'static str,
    /// Middleware for what is added to a router from now on, below a path.
    later: RefCell<HashMap<usize, Vec<(String, Guard)>>>,
}

pub(super) fn imported(p: &Program, file: u32) -> Option<&'static str> {
    PACKAGES
        .iter()
        .find(|(_, words)| p.uses(file, words))
        .map(|(fw, _)| *fw)
}

/// The framework most files are written for.
pub(super) fn main_of(p: &Program) -> &'static str {
    let mut best = ("", 0);
    for (fw, words) in PACKAGES {
        let n = (0..p.files.len())
            .filter(|f| p.uses(*f as u32, words))
            .count();
        if n > best.1 {
            best = (fw, n);
        }
    }
    best.0
}

/// Methods written as text or as `Method.get`; a set gives several.
pub(super) fn stated(v: &V) -> Vec<String> {
    v.items()
        .iter()
        .filter_map(|v| {
            let last = v.last()?;
            method_name(last).or_else(|| v.as_str().is_some().then(|| last.to_uppercase()))
        })
        .collect()
}

pub(super) struct New {
    pub methods: Vec<String>,
    pub path: Path,
    pub handler: V,
    pub guards: Vec<Guard>,
    pub extra: V,
    /// File and line, when they are not those of the call.
    pub at: Option<(u32, u32)>,
}

impl New {
    pub fn of(method: &str, path: Path, handler: V) -> Self {
        Self {
            methods: if method.is_empty() {
                Vec::new()
            } else {
                vec![method.to_owned()]
            },
            path,
            handler,
            guards: Vec::new(),
            extra: V::Nil,
            at: None,
        }
    }
}

impl DartHost {
    pub fn new(p: &Program) -> Self {
        Self {
            main: main_of(p),
            later: RefCell::new(HashMap::new()),
        }
    }

    fn fw(&self, p: &Program, file: u32) -> &'static str {
        imported(p, file).unwrap_or(self.main)
    }

    fn router(&self, p: &Program, name: &str, file: u32) -> Option<&'static str> {
        // A generated class may extend the library's under the same name.
        let own = p
            .decl(name, file)
            .is_some_and(|d| d.kind == Kind::Struct && !d.supers.iter().any(|s| s.name == *d.name));
        if own {
            return None;
        }
        let fw = self.fw(p, file);
        let known: &[&str] = match fw {
            "shelf_router" => &["Router", "RouterPlus"],
            "dart_frog" => &["Router"],
            "serverpod" => &[
                "Serverpod",
                "WebServer",
                "RelicRouter",
                "RelicApp",
                "Router",
            ],
            "conduit" => &["Router"],
            "alfred" => &["Alfred", "NestedRoute"],
            "angel3" => &["Angel", "Router", "Routable", "ChainedRouter"],
            _ => &[],
        };
        known.contains(&name).then_some(fw)
    }

    pub(super) fn add(&self, it: &mut Interp<'_>, node: usize, new: New, c: &Call<'_>) {
        let (handler, around) = unwrapped(new.handler);
        let path = join("", new.path.as_deref().unwrap_or(""));
        let mut guards = self.from(node, &path);
        guards.extend(new.guards);
        guards.extend(around);
        let (file, line) = new.at.unwrap_or((c.file(), c.line));
        it.route(
            node,
            Route {
                methods: new.methods,
                path: new.path,
                file,
                line,
                handler,
                guards,
                extra: new.extra,
            },
        );
    }

    /// Middleware added so far for a path.
    fn from(&self, node: usize, path: &str) -> Vec<Guard> {
        let later = self.later.borrow();
        let all = later.get(&node).into_iter().flatten();
        all.filter(|(at, _)| path.starts_with(at.as_str()))
            .map(|(_, g)| g.clone())
            .collect()
    }

    fn later_on(&self, node: usize, at: &str, guards: Vec<Guard>) {
        let at = at.trim_end_matches(['*', '/']);
        let mut later = self.later.borrow_mut();
        let all = later.entry(node).or_default();
        all.extend(guards.into_iter().map(|g| (at.to_owned(), g)));
    }

    fn child(&self, it: &mut Interp<'_>, node: usize, c: &Call<'_>, more: Vec<Guard>) -> V {
        let path = c.path(0);
        let mut guards = self.from(node, path.as_deref().unwrap_or(""));
        guards.extend(more);
        it.child(node, path, guards, c)
    }

    /// The guards in a named argument.
    fn given(it: &Interp<'_>, c: &Call<'_>, label: &str) -> Vec<Guard> {
        c.args
            .iter()
            .position(|(l, _)| l.as_deref() == Some(label))
            .map(|i| it.guards(c, i))
            .unwrap_or_default()
    }

    // ----- shelf_router -----

    fn shelf(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let new = match name {
            "all" => New::of("", c.path(0), c.arg(1)),
            "add" => {
                if c.args.len() == 1 {
                    // `Cascade().add(router).add(files)`
                    let (v, guards) = unwrapped(c.arg(0));
                    if let V::Node(child) = v {
                        it.mount(node, Ok(String::new()), child, guards, c);
                    } else if matches!(v, V::Fun(..) | V::Rec(_)) {
                        let mut new = New::of("", Ok("/*".to_owned()), v);
                        new.guards = guards;
                        self.add(it, node, new, c);
                    }
                    return Some(V::Node(node));
                }
                New {
                    methods: stated(&c.arg(0)),
                    ..New::of("", c.path(1), c.arg(2))
                }
            }
            "mount" => {
                self.shelf_mount(it, node, c);
                return Some(V::Nil);
            }
            "use" => {
                self.later_on(node, "", it.guards(c, 0));
                return Some(V::Nil);
            }
            _ => {
                let mut new = New::of(&verb(name)?, c.path(0), c.arg(1));
                // shelf_plus: `get('/x', handler, use: middleware)`
                new.guards = Self::given(it, c, "use");
                new
            }
        };
        self.add(it, node, new, c);
        Some(V::Nil)
    }

    fn shelf_mount(&self, it: &mut Interp<'_>, node: usize, c: &Call<'_>) {
        // Early versions take a router without a prefix.
        let at = c.args.len().saturating_sub(1).min(1);
        let path = if at == 0 {
            Ok(String::new())
        } else {
            c.path(0)
        };
        let (v, guards) = unwrapped(c.arg(at));
        let made = ["router", "handler", "call"]
            .iter()
            .find_map(|name| router_of(it, &v, name));
        match made.or(v.node()) {
            Some(child) => it.mount(node, path, child, guards, c),
            None => {
                let path = path.map(|p| format!("{}/*", p.trim_end_matches('/')));
                let mut new = New::of("", path, v);
                new.guards = guards;
                self.add(it, node, new, c);
            }
        }
    }

    /// The router that shelf_router_generator makes for a class.
    fn annotated(&self, it: &mut Interp<'_>, class: &str, on: &V, c: &Call<'_>) -> V {
        let v = it.node("shelf_router");
        let Some(node) = v.node() else { return v };
        let p = it.p;
        for f in p.methods(class) {
            for a in f.attrs.iter().filter(|a| a.name.starts_with("Route")) {
                let word = a.last();
                let texts: Vec<&str> = a.args.iter().filter_map(|t| t.text()).collect();
                let (methods, path) = match (word, &texts[..]) {
                    ("Route", [method, path, ..]) => (vec![method.to_uppercase()], *path),
                    ("all" | "mount", [path, ..]) => (Vec::new(), *path),
                    (word, [path, ..]) => (verb(word).into_iter().collect(), *path),
                    _ => continue,
                };
                let at = Call {
                    args: Vec::new(),
                    xs: &[],
                    gens: &[],
                    env: Rc::clone(&c.env),
                    line: a.line,
                };
                if word == "mount" {
                    let given = if f.params.is_empty() {
                        it.send(on, &f.name, Vec::new())
                    } else {
                        None
                    };
                    let (inner, guards) = unwrapped(given.unwrap_or_default());
                    let made = router_of(it, &inner, "router").or(inner.node());
                    if let Some(child) = made {
                        it.mount(node, Ok(path.to_owned()), child, guards, &at);
                        continue;
                    }
                }
                let path = if word == "mount" {
                    format!("{}/*", path.trim_end_matches('/'))
                } else {
                    path.to_owned()
                };
                let handler = it.fun(f);
                it.route(
                    node,
                    Route {
                        methods,
                        path: Ok(path),
                        file: f.file,
                        line: a.line,
                        handler,
                        guards: Vec::new(),
                        extra: V::Nil,
                    },
                );
            }
        }
        v
    }

    // ----- Alfred -----

    fn alfred(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let guards = Self::given(it, c, "middleware");
        if name == "route" {
            return Some(self.child(it, node, c, guards));
        }
        let method = match name {
            "all" => String::new(),
            _ => verb(name)?,
        };
        if name == "all" && self.passing(it, node, c) {
            return Some(V::Nil);
        }
        let mut new = New::of(&method, c.path(0), c.arg(1));
        new.guards = guards;
        self.add(it, node, new, c);
        Some(V::Nil)
    }

    /// `app.all('*', check)`: a handler for many paths that gives no answer of
    /// its own only stands before the routes.
    fn passing(&self, it: &Interp<'_>, node: usize, c: &Call<'_>) -> bool {
        let Ok(path) = c.path(0) else { return false };
        let handler = c.arg(1);
        if !path.ends_with('*') || answers(it.p, &handler) {
            return false;
        }
        self.later_on(node, &path, it.guards(c, 1));
        true
    }

    // ----- Angel -----

    fn angel(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let guards = Self::given(it, c, "middleware");
        match name {
            "group" | "groupAsync" => {
                let child = self.child(it, node, c, guards);
                it.apply(&c.arg(1), vec![child.clone()]);
                return Some(child);
            }
            "chain" => {
                let mut all = self.from(node, "");
                all.extend(it.guards(c, 0));
                return Some(it.child(node, Ok(String::new()), all, c));
            }
            "mount" => {
                if let V::Node(child) = c.arg(1) {
                    it.mount(node, c.path(0), child, self.from(node, ""), c);
                }
                return Some(V::Nil);
            }
            "use" => {
                angel::service(self, it, node, c);
                return Some(c.arg(1));
            }
            "fallback" => {
                self.later_on(node, "", it.guards(c, 0));
                return Some(V::Nil);
            }
            "configure" | "mountController" => {
                angel::configure(self, it, node, name, c);
                return Some(V::Nil);
            }
            _ => {}
        }
        let mut new = match name {
            "addRoute" => New {
                methods: stated(&c.arg(0)),
                ..New::of("", c.path(1), c.arg(2))
            },
            "all" => {
                if self.passing(it, node, c) {
                    return Some(V::Nil);
                }
                New::of("", c.path(0), c.arg(1))
            }
            _ => New::of(&verb(name)?, c.path(0), c.arg(1)),
        };
        new.guards = guards;
        self.add(it, node, new, c);
        Some(V::Nil)
    }

    // ----- Conduit -----

    /// `route("/x/[:id]")`: controllers are linked to it one after the other.
    fn conduit(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        if name != "route" {
            return None;
        }
        let links = it.rec("links", c, Vec::new());
        let new = New {
            extra: links.clone(),
            ..New::of("", c.path(0), V::Nil)
        };
        self.add(it, node, new, c);
        Some(links)
    }

    // ----- Serverpod's web server -----

    fn relic(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let new = match name {
            "addRoute" => {
                let path = if c.args.len() > 1 {
                    c.path(1)
                } else {
                    Ok("/".to_owned())
                };
                return Some(self.web_route(it, node, &c.arg(0), path, c));
            }
            "injectAt" => return Some(self.web_route(it, node, &c.arg(1), c.path(0), c)),
            "inject" => return Some(self.web_route(it, node, &c.arg(0), Ok(String::new()), c)),
            "addMiddleware" | "use" => {
                let (mw, at) = if name == "use" { (1, 0) } else { (0, 1) };
                let at = c.arg(at);
                self.later_on(node, at.as_str().unwrap_or(""), it.guards(c, mw));
                return Some(V::Node(node));
            }
            "group" => return Some(self.child(it, node, c, Vec::new())),
            "attach" => {
                if let V::Node(child) = c.arg(1) {
                    it.mount(node, c.path(0), child, self.from(node, ""), c);
                }
                return Some(V::Nil);
            }
            "any" => New::of("", c.path(0), c.arg(1)),
            "add" | "anyOf" => New {
                methods: stated(&c.arg(0)),
                ..New::of("", c.path(1), c.arg(2))
            },
            _ => New::of(&verb(name)?, c.path(0), c.arg(1)),
        };
        self.add(it, node, new, c);
        Some(V::Nil)
    }

    fn web_route(
        &self,
        it: &mut Interp<'_>,
        node: usize,
        route: &V,
        path: Path,
        c: &Call<'_>,
    ) -> V {
        let p = it.p;
        if let V::Obj(o) = route {
            // `super(host: 'www.example.com')`
            let ctor = p.method(&o.ty, &o.ty);
            let host = ctor
                .and_then(|f| host_in(&f.src))
                .and_then(|h| host_guard(&V::str(&h)));
            if p.method(&o.ty, "injectIn").is_some() {
                let mut guards = self.from(node, "");
                guards.extend(host);
                let child = it.child(node, path, guards, c);
                it.send(route, "injectIn", vec![child]);
                return V::Nil;
            }
            let handler = ["handleCall", "handle", "build", "call"]
                .iter()
                .find_map(|name| p.method(&o.ty, name));
            let mut methods = Vec::new();
            if let Some(f) = ctor {
                methods_in(&f.src, &mut methods);
            }
            if methods.is_empty() {
                methods.push("GET".to_owned());
            }
            let handler = handler.map(|f| it.fun(f)).unwrap_or_default();
            let new = New {
                methods,
                guards: host.into_iter().collect(),
                ..New::of("", path, handler)
            };
            self.add(it, node, new, c);
            return V::Nil;
        }
        // Files are served for every path below.
        let path = match (route.rec("library"), path) {
            (Some(_), Ok(p)) if !p.contains('*') => Ok(format!("{}/*", p.trim_end_matches('/'))),
            (_, path) => path,
        };
        let new = New::of("GET", path, route.clone());
        self.add(it, node, new, c);
        V::Nil
    }
}

/// `Method.get` in the arguments a constructor passes on.
fn methods_in(toks: &[Tok], out: &mut Vec<String>) {
    for (i, t) in toks.iter().enumerate() {
        let named =
            i > 1 && toks[i - 1].is(".") && toks[i - 2].id().is_some_and(|w| w.ends_with("Method"));
        if let (true, Some(m)) = (named, t.id().and_then(method_name)) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
        methods_in(t.kids(), out);
    }
}

/// The host in the arguments a constructor passes on.
fn host_in(toks: &[Tok]) -> Option<String> {
    toks.iter().enumerate().find_map(|(i, t)| {
        let named = t.id() == Some("host") && toks.get(i + 1).is_some_and(|t| t.is(":"));
        let own = named
            .then(|| toks.get(i + 2)?.text().map(str::to_owned))
            .flatten();
        own.or_else(|| host_in(t.kids()))
    })
}

fn verb(name: &str) -> Option<String> {
    match name {
        "connect" | "trace" => Some(name.to_uppercase()),
        // Not `del`, `add_get` and the like.
        "get" | "post" | "put" | "delete" | "patch" | "head" | "options" => method_name(name),
        _ => None,
    }
}

/// A handler without the middleware that was put around it.
pub(super) fn unwrapped(v: V) -> (V, Vec<Guard>) {
    match v.rec("wrapped") {
        Some(r) => (r.get("f"), kept(r, "guards")),
        None => (v, Vec::new()),
    }
}

/// The router an object of the program gives.
fn router_of(it: &mut Interp<'_>, v: &V, name: &str) -> Option<usize> {
    let V::Obj(o) = v else { return None };
    let f = it.p.method(&o.ty, name)?;
    if !f.params.is_empty() {
        return None;
    }
    unwrapped(it.send(v, name, Vec::new())?).0.node()
}

/// Whether a handler answers itself rather than letting others do so.
fn answers(p: &Program, v: &V) -> bool {
    let Some(f) = v.fun() else { return false };
    let lower = f.name.to_ascii_lowercase();
    if lower.contains("middleware") || lower.contains("cors") || authy(&lower) {
        return false;
    }
    let gives = |x: &X| match &x.e {
        E::Null | E::Assign(..) => false,
        E::Name(parts, _) => {
            // `(req, res) => checkLogin`
            let named = parts.last().and_then(|n| p.func(None, n, f.file));
            named.is_none()
        }
        E::Call(g, _) => match &g.e {
            E::Dot(Some(_), name, _) => {
                ["json", "send", "write", "serialize", "render"].contains(&&**name)
            }
            _ => false,
        },
        E::Str(_) | E::Cat(_) | E::Map(_) | E::List(_) => true,
        _ => false,
    };
    let body = f.body();
    let mut found = body.len() == 1 && body.first().is_some_and(gives);
    walk_all(&body, &mut |x| match &x.e {
        E::Return(Some(v)) => found |= gives(v),
        E::Call(..) => found |= gives(x),
        _ => {}
    });
    found
}

impl Host for DartHost {
    fn words(&self) -> &[&'static str] {
        &[
            "Router",
            "RouterPlus",
            "Alfred",
            "NestedRoute",
            "Angel",
            "Routable",
            "ChainedRouter",
            "Pipeline",
            "Cascade",
            "Serverpod",
            "WebServer",
            "RelicRouter",
            "RelicApp",
        ]
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let last = name.rsplit('.').next()?;
        let fw = self.fw(it.p, c.file());
        if let Some(class) = last
            .strip_prefix("_$")
            .and_then(|n| n.strip_suffix("Router"))
        {
            return Some(self.annotated(it, class, &c.arg(0), c));
        }
        let made = self.router(it.p, last, c.file()).is_some();
        if !made
            && it
                .p
                .decl(last, c.file())
                .is_some_and(|d| d.kind == Kind::Struct)
        {
            return None;
        }
        if let Some(fw) = self.router(it.p, last, c.file()) {
            let v = it.node(fw);
            if let (Some(node), Some(base)) = (v.node(), c.named("basePath")) {
                it.nodes[node].at = c.path_of(0, &base);
            }
            return Some(v);
        }
        let library = matches!(
            last,
            "ManagedObjectController"
                | "AuthController"
                | "AuthCodeController"
                | "AuthRedirectController"
                | "webSocketHandler"
                | "fromShelfHandler"
        );
        if library || FILES.contains(&last) {
            let of = c.gens.first().map(|t| V::str(&t.name)).unwrap_or_default();
            return Some(it.rec("library", c, vec![("name", V::str(last)), ("of", of)]));
        }
        match last {
            "Pipeline" => Some(it.rec("pipe", c, Vec::new())),
            "Cascade" => Some(it.node(if fw == "dart_frog" {
                fw
            } else {
                "shelf_router"
            })),
            // angel3_static: `files.handleRequest` is the handler
            "VirtualDirectory" | "CachingVirtualDirectory" => {
                let f = it.rec("library", c, vec![("name", V::str(last))]);
                Some(it.rec("folder", c, vec![("handleRequest", f)]))
            }
            "Authorizer" => Some(it.rec("made", c, vec![("name", V::str("Authorizer"))])),
            "ioc" if fw == "angel3" => Some(c.arg(0)),
            // Several handlers in a row: the last one answers.
            "chain" if fw == "angel3" => {
                let mut all = it.guards(c, 0);
                let f = all.pop().map(|g| g.v).unwrap_or_default();
                let guards = V::list(all.iter().map(packed).collect());
                Some(it.rec("wrapped", c, vec![("f", f), ("guards", guards)]))
            }
            _ => None,
        }
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        match on {
            V::Rec(r) if r.tag == "pipe" => {
                match name {
                    "addMiddleware" => {
                        for g in it.guards(c, 0) {
                            r.push("guards", packed(&g));
                        }
                    }
                    "addHandler" => {
                        let (f, inner) = unwrapped(c.arg(0));
                        let mut guards = kept(r, "guards");
                        guards.extend(inner);
                        if let V::Node(child) = f {
                            let v = it.node("shelf_router");
                            it.mount(v.node()?, Ok(String::new()), child, guards, c);
                            return Some(v);
                        }
                        let guards = V::list(guards.iter().map(packed).collect());
                        return Some(it.rec("wrapped", c, vec![("f", f), ("guards", guards)]));
                    }
                    _ => {}
                }
                return Some(on.clone());
            }
            V::Rec(r) if r.tag == "links" => {
                if name == "link" || name == "linkFunction" {
                    let text = c.xs.first().map(|a| source(&a.v)).unwrap_or_default();
                    let v = if name == "link" {
                        it.apply(&c.arg(0), Vec::new())
                    } else {
                        c.arg(0)
                    };
                    r.push("all", if v.is_nil() { V::str(&text) } else { v });
                }
                return Some(on.clone());
            }
            V::Name(n) if n.ends_with("Authorizer") && matches!(name, "bearer" | "basic") => {
                let name = V::str(&format!("Authorizer.{name}"));
                return Some(it.rec("made", c, vec![("name", name)]));
            }
            V::Name(n) if FILES.contains(&n.rsplit('.').next().unwrap_or(n)) => {
                return Some(it.rec("library", c, vec![("name", V::str(n))]));
            }
            // `Api.create()` where `create` is a constructor
            V::Name(n) => {
                let class = n.rsplit('.').next().unwrap_or(n);
                // `models.User()`: a class behind the name of an import.
                if name.starts_with(|c: char| c.is_ascii_uppercase())
                    && it.p.decl(class, c.file()).is_none()
                {
                    if let Some(v) = self.call(it, name, c) {
                        return Some(v);
                    }
                    let d = Rc::clone(it.p.decl(name, c.file())?);
                    return Some(it.construct(&d.name, c.args.clone(), d.file));
                }
                let f = it.p.func(Some(class), name, c.file())?;
                if !f.has("ctor") || f.has("factory") {
                    return None;
                }
                let f = Rc::clone(f);
                let obj = it.construct(&Rc::from(class), Vec::new(), c.file());
                it.invoke(&f, None, Some(obj.clone()), c.args.clone());
                return Some(obj);
            }
            _ => {}
        }
        let node = on.node()?;
        match it.fw(node) {
            "shelf_router" | "dart_frog" => self.shelf(it, node, name, c),
            "alfred" => self.alfred(it, node, name, c),
            "angel3" => self.angel(it, node, name, c),
            "conduit" => self.conduit(it, node, name, c),
            "serverpod" => self.relic(it, node, name, c),
            _ => None,
        }
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        let ty = ty.inside(&["?", "Future"]);
        self.router(it.p, &ty.name, file).map(|fw| it.node(fw))
    }

    fn assign(&self, it: &mut Interp<'_>, on: &V, name: &str, v: &V) -> bool {
        let V::Node(node) = on else { return false };
        if let ("basePath", Some(at)) = (name, v.as_str()) {
            it.nodes[*node].at = Ok(at.to_owned());
        }
        !name.is_empty()
    }

    fn join(&self, fw: &str, prefix: &str, path: &str) -> String {
        // A prefix with a slash at its end keeps it for the route `/`.
        let kept = matches!(fw, "shelf_router" | "dart_frog") && path == "/" && prefix.len() > 1;
        if kept && prefix.ends_with('/') {
            return prefix.to_owned();
        }
        join(prefix, path)
    }

    fn part(&self, fw: &str, name: &str) -> bool {
        matches!(name, "call" | "handler" | "router" | "webServer")
            || (fw == "serverpod" && name == "app")
    }
}

/// The expression behind a tear-off such as `UserController().configureServer`.
pub(super) fn torn<'x>(x: &'x X, member: &str) -> Option<&'x X> {
    match &x.e {
        E::Dot(Some(base), name, _) if &**name == member => Some(base),
        _ => None,
    }
}

/// How an unknown value is named in a remark.
pub(super) fn shown(c: &Call<'_>, i: usize) -> String {
    c.xs.get(i).map(|a| callee(&a.v)).unwrap_or_default()
}
