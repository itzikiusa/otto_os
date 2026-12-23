//! What the routers of the Zig frameworks mean.

use std::collections::HashSet;
use std::rc::Rc;

use super::items::package;
use crate::langs::tokens::eval::{packed, Guard, Host, Interp, Route};
use crate::langs::tokens::lex::Tok;
use crate::langs::tokens::syn::{Func, Kind, Program, Ty, E};
use crate::langs::tokens::value::{callee, source, Call, Path, Rec, V};

const PACKAGES: &[(&str, &[&str])] = &[
    ("http.zig", &["httpz", "http.zig"]),
    ("zap", &["zap"]),
    ("jetzig", &["jetzig"]),
    ("tokamak", &["tokamak"]),
];

pub(super) const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "options", "head"];

pub(super) fn imported(p: &Program, file: u32) -> Option<&'static str> {
    // Tokamak hands on the types of http.zig, so it goes first.
    PACKAGES
        .iter()
        .rev()
        .find(|(_, names)| names.iter().any(|n| p.uses(file, &[&package(n)])))
        .map(|(fw, _)| *fw)
}

pub(super) struct ZigHost {
    /// The framework most files import, for those that import none.
    main: &'static str,
}

/// A path that is only known when the program runs is kept as its source.
fn path_value(path: Path) -> (&'static str, V) {
    match path {
        Ok(path) => ("path", V::str(&path)),
        Err(code) => ("code", V::str(&code)),
    }
}

fn path_in(r: &Rec) -> Option<Path> {
    if let Some(code) = r.get("code").text() {
        return Some(Err(code));
    }
    r.get("path").text().map(Ok)
}

/// The members of a type that is named: `@"GET /users/:id"`.
fn named_routes(p: &Program, name: &str) -> Vec<Rc<Func>> {
    let last = name.rsplit('.').next().unwrap_or(name);
    let route = |f: &&Rc<Func>| {
        f.name.split_once(' ').is_some_and(|(verb, path)| {
            path.starts_with('/')
                && !verb.is_empty()
                && verb.bytes().all(|b| b.is_ascii_alphabetic())
        })
    };
    let own: Vec<Rc<Func>> = p
        .methods(name)
        .chain(p.methods(last).filter(|_| last != name))
        .filter(route)
        .cloned()
        .collect();
    if !own.is_empty() {
        return own;
    }
    // A file is a type as well.
    let stem = format!("{}.zig", name.replace('.', "/"));
    p.funcs
        .iter()
        .filter(|f| f.owner.is_none() && p.rel(f.file) == stem)
        .filter(route)
        .cloned()
        .collect()
}

impl ZigHost {
    pub fn new(p: &Program) -> Self {
        let mut best = ("", 0);
        for (fw, _) in PACKAGES {
            let n = (0..p.files.len())
                .filter(|f| imported(p, *f as u32) == Some(fw))
                .count();
            if n > best.1 {
                best = (fw, n);
            }
        }
        Self { main: best.0 }
    }

    fn fw(&self, p: &Program, file: u32) -> &'static str {
        imported(p, file).unwrap_or(self.main)
    }

    /// A function or type of a framework, by its whole name.
    fn library(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let (root, rest) = name.split_once('.')?;
        match root {
            "httpz" | "http.zig" => Self::httpz(it, rest, c),
            "zap" => Self::zap(it, rest, c),
            "jetzig" => (rest == "init" || rest == "App.init").then(|| it.node("jetzig")),
            "tokamak" => Self::tokamak(it, rest, c),
            "std" => {
                // A table from paths to handlers, as Zap's examples keep one.
                let table = rest.contains("HashMap")
                    && c.args
                        .iter()
                        .any(|(_, v)| v.last() == Some("HttpRequestFn"));
                table.then(|| it.node("zap"))
            }
            _ => None,
        }
    }

    // ----- http.zig -----

    fn httpz(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        if !matches!(
            name,
            "Server" | "ServerCtx" | "ServerApp" | "ServerWithErrorHandler"
        ) {
            return None;
        }
        let mut guards = Vec::new();
        // The handler may look at every request before it is passed on.
        if let Some(app) = c.arg(0).last() {
            if let Some(f) = it.p.method(app, "dispatch") {
                let f = Rc::clone(f);
                let v = it.fun(&f);
                guards.push(packed(&Guard {
                    name: Rc::from(format!("{app}.dispatch").as_str()),
                    v,
                }));
            }
        }
        let fields = vec![("name", V::str("server")), ("guards", V::list(guards))];
        Some(it.rec("kind", c, fields))
    }

    /// The guards of `.{ .middlewares = &.{ cors }, .dispatcher = f }`.
    fn config(it: &Interp<'_>, c: &Call<'_>, i: usize) -> Vec<Guard> {
        let v = c.arg(i);
        let mut out = Vec::new();
        for name in ["middlewares", "dispatcher"] {
            for v in v.at(name).items() {
                if v.is_nil() {
                    continue;
                }
                let name = match &v {
                    V::Fun(f, _) => f.name.to_string(),
                    V::Rec(r) => r.get("name").text().unwrap_or_default(),
                    V::Name(n) => n.to_string(),
                    V::Obj(o) => o.ty.to_string(),
                    _ => String::new(),
                };
                out.push(Guard {
                    name: Rc::from(name.as_str()),
                    v,
                });
            }
        }
        // Middleware that could not be followed still is there.
        if out.is_empty() && matches!(v, V::Map(_)) {
            let text = c.xs.get(i).map(|a| source(&a.v)).unwrap_or_default();
            if text.contains("uth") && text.contains("middlewares") {
                out.extend(it.guards(c, i).into_iter().take(1).map(|g| Guard {
                    name: Rc::from("auth"),
                    v: g.v,
                }));
            }
        }
        out
    }

    fn httpz_method(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        match name {
            "router" => {
                for g in Self::config(it, c, 0) {
                    it.guard_added(node, g);
                }
                return Some(V::Node(node));
            }
            "group" => {
                let guards = Self::config(it, c, 1);
                return Some(it.child(node, c.path(0), guards, c));
            }
            "middleware" => {
                let name = c
                    .arg(0)
                    .text()
                    .or_else(|| c.xs.first().map(|a| callee(&a.v)));
                let name = name.unwrap_or_default();
                let last = name.rsplit('.').next().unwrap_or(&name).to_owned();
                let decl = it.p.decl(&name, c.file());
                let own = decl
                    .or_else(|| it.p.decl(&last, c.file()))
                    .map(|d| Rc::clone(&d.name));
                return Some(match own {
                    Some(ty) => it.instance(&ty, c.file()),
                    None => it.rec("made", c, vec![("name", V::str(&name))]),
                });
            }
            _ => {}
        }
        let word = match name.strip_prefix("try") {
            Some(rest) => rest.to_ascii_lowercase(),
            None => name.to_owned(),
        };
        let known = VERBS.contains(&word.as_str()) || matches!(&*word, "trace" | "connect");
        let (methods, at) = match &*word {
            "all" => (Vec::new(), 0),
            "method" => (vec![c.arg(0).text()?.to_uppercase()], 1),
            _ if known => (vec![word.to_uppercase()], 0),
            _ => return None,
        };
        let replaces = c.arg(at + 2).at("middleware_strategy").last() == Some("replace");
        let extra = if replaces {
            it.rec("alone", c, Vec::new())
        } else {
            V::Nil
        };
        it.route(
            node,
            Route {
                methods,
                path: c.path(at),
                file: c.file(),
                line: c.line,
                handler: c.arg(at + 1),
                guards: Self::config(it, c, at + 2),
                extra,
            },
        );
        Some(V::Nil)
    }

    // ----- Zap -----

    fn zap(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let kind = |what: &str| ("name", V::str(what));
        match name {
            "Router.init" => return Some(it.node("zap")),
            "App.Create" => {
                let endpoint = ("Endpoint", V::Name(Rc::from("zap.Endpoint")));
                return Some(it.rec("kind", c, vec![kind("app"), endpoint]));
            }
            "Endpoint.Authenticating" | "Endpoint.Authenticator" => {
                return Some(it.rec("kind", c, vec![kind("guarded"), ("with", c.arg(1))]));
            }
            "AuthenticatingEndpoint" => {
                return Some(it.rec("kind", c, vec![kind("guarded"), ("with", c.arg(0))]));
            }
            "Middleware.EndpointHandler" => {
                return Some(it.rec("kind", c, vec![kind("passed")]));
            }
            _ => {}
        }
        let of = name.strip_suffix(".init").unwrap_or(name);
        let scheme = match of.rsplit('.').next().unwrap_or(of) {
            "BearerSingle" | "BearerMulti" | "BearerAuthSingle" | "BearerAuthMulti" => "bearer",
            "Basic" | "BasicAuth" => "basic",
            "UserPassSession" | "UserPassSessionAuth" => "session",
            _ => "",
        };
        if !scheme.is_empty() {
            return Some(it.rec("scheme", c, vec![kind(scheme)]));
        }
        let (of, made) = name.rsplit_once('.')?;
        if made != "init" {
            return None;
        }
        if of.ends_with("Listener") {
            let v = it.node("zap");
            for (_, settings) in c.args.iter().filter(|(_, v)| matches!(v, V::Map(_))) {
                Self::settings(it, v.node()?, settings, c);
            }
            return Some(v);
        }
        if matches!(of, "Endpoint" | "SimpleEndpoint") {
            let map = c
                .args
                .iter()
                .map(|(_, v)| v)
                .find(|v| matches!(v, V::Map(_)))?;
            return Some(it.rec("endpoint", c, vec![("map", map.clone())]));
        }
        None
    }

    /// A server of Zap calls one function for whatever no router took.
    fn settings(it: &mut Interp<'_>, node: usize, settings: &V, c: &Call<'_>) {
        if let Some(dir) = settings.at("public_folder").text() {
            it.route(
                node,
                Route {
                    methods: vec!["GET".to_owned()],
                    path: Ok("/*".to_owned()),
                    file: c.file(),
                    line: c.line,
                    handler: it.rec("files", c, vec![("dir", V::str(&dir))]),
                    guards: Vec::new(),
                    extra: V::Nil,
                },
            );
        }
        let handler = settings.at("on_request");
        let Some(f) = handler.fun().filter(|f| compares(&f.src)) else {
            return;
        };
        it.look(
            f.file,
            f.line,
            f.name.to_string(),
            "This function compares the path itself, so its routes were not read.",
        );
    }

    fn zap_method(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let (path, handler) = match name {
            "handle_func" => (c.path(0), c.arg(2)),
            "handle_func_unbound" | "put" => (c.path(0), c.arg(1)),
            "register" => {
                Self::register(it, node, &c.arg(0), Vec::new(), c);
                return Some(V::Nil);
            }
            _ => return None,
        };
        it.route(
            node,
            Route {
                methods: Vec::new(),
                path,
                file: c.file(),
                line: c.line,
                handler,
                guards: Vec::new(),
                extra: V::Nil,
            },
        );
        Some(V::Nil)
    }

    /// The routes of an endpoint: one path, and a function per method.
    fn register(it: &mut Interp<'_>, node: usize, v: &V, mut guards: Vec<Guard>, c: &Call<'_>) {
        let unread = |it: &mut Interp<'_>| {
            let text = c.xs.first().map(|a| source(&a.v)).unwrap_or_default();
            it.look(
                c.file(),
                c.line,
                format!("register({text})"),
                "What this endpoint is made of was not found.",
            );
        };
        match v {
            V::Rec(r) if r.tag == "guarded" => {
                if let V::Rec(scheme) = r.get("with") {
                    guards.push(Guard {
                        name: Rc::from(
                            format!("zap.{}", scheme.get("name").text().unwrap_or_default())
                                .as_str(),
                        ),
                        v: V::Rec(scheme),
                    });
                }
                Self::register(it, node, &r.get("ep"), guards, c);
            }
            V::Rec(r) if r.tag == "endpoint" => {
                let map = r.get("map");
                let path = match map.at("path").text() {
                    Some(path) => Ok(path),
                    None => Err(".path".to_owned()),
                };
                for verb in VERBS {
                    let handler = map.at(verb);
                    if matches!(handler, V::Nil | V::Null) {
                        continue;
                    }
                    let whole = it.rec(
                        "endpoint",
                        c,
                        vec![("unauthorized", map.at("unauthorized"))],
                    );
                    it.route(
                        node,
                        Route {
                            methods: vec![verb.to_uppercase()],
                            path: path.clone(),
                            file: r.file,
                            line: r.line,
                            handler,
                            guards: guards.clone(),
                            extra: whole,
                        },
                    );
                }
            }
            V::Obj(o) => {
                let p = it.p;
                // Older versions keep the endpoint in a field.
                let is_one =
                    |v: &V| matches!(v, V::Rec(r) if matches!(r.tag, "endpoint" | "guarded"));
                let fields = o.f.borrow().clone();
                let held = fields.into_iter().filter(|(_, v)| is_one(v));
                let held = held.min_by(|a, b| a.0.cmp(&b.0)).map(|(_, v)| v);
                if let Some(held) = held {
                    Self::register(it, node, &held, guards, c);
                    return;
                }
                let default = p.decl(&o.ty, o.file).and_then(|d| {
                    let field = d.fields.iter().find(|f| &*f.name == "path")?;
                    field.default.clone()
                });
                let mut path = o.f.borrow().get("path").cloned().unwrap_or_default();
                if let (true, Some(x)) = (path.is_nil(), default) {
                    path = it.eval(&x, &c.env);
                }
                let path = path.text().ok_or_else(|| format!("{}.path", o.ty));
                let denied = p.method(&o.ty, "unauthorized").cloned();
                let denied = denied.map(|f| it.fun(&f)).unwrap_or_default();
                let mut any = false;
                for verb in VERBS {
                    let Some(f) = p.method(&o.ty, verb).cloned() else {
                        continue;
                    };
                    any = true;
                    let handler = it.fun(&f);
                    let extra = it.rec("endpoint", c, vec![("unauthorized", denied.clone())]);
                    it.route(
                        node,
                        Route {
                            methods: vec![verb.to_uppercase()],
                            path: path.clone(),
                            file: f.file,
                            line: f.line,
                            handler,
                            guards: guards.clone(),
                            extra,
                        },
                    );
                }
                if !any {
                    unread(it);
                }
            }
            _ => unread(it),
        }
    }

    // ----- Tokamak -----

    fn tokamak(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let name = name.strip_prefix("Route.").unwrap_or(name);
        match name {
            "Server.init" | "Server.start" => {
                let v = it.node("tokamak");
                let node = v.node()?;
                for (_, v) in &c.args {
                    let routes = match v {
                        V::List(all) => all.iter().any(is_route),
                        V::Name(n) => !named_routes(it.p, n).is_empty(),
                        v => is_route(v),
                    };
                    if routes {
                        Self::serve(it, node, v, c);
                    }
                }
                return Some(v);
            }
            "router" => {
                let V::Name(name) = c.arg(0) else {
                    return None;
                };
                let children = Self::members(it, &name, c);
                return Some(it.rec("group", c, vec![("children", children)]));
            }
            "group" => {
                let path = path_value(c.path(0));
                return Some(it.rec("group", c, vec![path, ("children", c.arg(1))]));
            }
            "provide" => {
                let guards = it.guards(c, 0).iter().map(packed).collect();
                let fields = vec![("guards", V::list(guards)), ("children", c.arg(1))];
                return Some(it.rec("group", c, fields));
            }
            "chain" => return Some(it.rec("group", c, vec![("children", c.arg(0))])),
            "send" | "redirect" => {
                return Some(it.rec(
                    "ready",
                    c,
                    vec![("what", V::str(name)), ("value", c.arg(0))],
                ));
            }
            _ if name.starts_with("static.") => return Some(it.rec("files", c, Vec::new())),
            _ if name.starts_with("swagger.") => {
                return Some(it.rec("ready", c, vec![("what", V::str(name))]));
            }
            _ => {}
        }
        let verb = name.strip_suffix('0').unwrap_or(name);
        if VERBS.contains(&verb) {
            let sends = verb == name && matches!(verb, "post" | "put" | "patch");
            let fields = vec![
                ("method", V::str(&verb.to_uppercase())),
                path_value(c.path(0)),
                ("handler", c.arg(1)),
                ("body", V::Bool(sends)),
            ];
            return Some(it.rec("route", c, fields));
        }
        // `tk.logger(.{}, &.{ .. })` and other wrappers of routes.
        let children = c.last();
        let wraps = children.items().iter().any(is_route);
        let fields = vec![
            (
                "guards",
                V::list(vec![packed(&Guard {
                    name: Rc::from(name),
                    v: V::Nil,
                })]),
            ),
            ("children", children),
        ];
        wraps.then(|| it.rec("group", c, fields))
    }

    /// The functions of a type whose names are routes.
    fn members(it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> V {
        let mut out = Vec::new();
        for f in named_routes(it.p, name) {
            let Some((verb, path)) = f.name.split_once(' ') else {
                continue;
            };
            let verb = verb.to_ascii_lowercase();
            let plain = verb.strip_suffix('0').unwrap_or(&verb);
            let sends = plain == verb && matches!(plain, "post" | "put" | "patch");
            let handler = it.fun(&f);
            let fields = vec![
                ("method", V::str(&plain.to_uppercase())),
                ("path", V::str(path)),
                ("handler", handler),
                ("body", V::Bool(sends)),
                ("file", V::Num(i64::from(f.file))),
                ("line", V::Num(i64::from(f.line))),
            ];
            out.push(it.rec("route", c, fields));
        }
        V::list(out)
    }

    /// Add a tree of routes to a server.
    pub fn serve(it: &mut Interp<'_>, node: usize, v: &V, c: &Call<'_>) {
        let all = match v {
            V::Map(_) => vec![v.clone()],
            v => v.items(),
        };
        for one in all {
            match &one {
                V::Rec(r) if r.tag == "route" => Self::one(it, node, r, c),
                V::Rec(r) if r.tag == "group" => {
                    let at = path_in(r).unwrap_or_else(|| Ok(String::new()));
                    let guards = crate::langs::tokens::eval::kept(r, "guards");
                    // Where the group is written, not where the server is made.
                    let here = Call {
                        args: Vec::new(),
                        xs: &[],
                        gens: &[],
                        env: it.outside(r.file),
                        line: r.line,
                    };
                    if let V::Node(child) = it.child(node, at, guards, &here) {
                        Self::serve(it, child, &r.get("children"), c);
                    }
                }
                V::Rec(r) if r.tag == "files" => {
                    let route = it.rec(
                        "route",
                        c,
                        vec![
                            ("method", V::str("GET")),
                            ("path", V::str("/*")),
                            ("handler", one.clone()),
                            ("file", V::Num(i64::from(r.file))),
                            ("line", V::Num(i64::from(r.line))),
                        ],
                    );
                    if let V::Rec(route) = &route {
                        Self::one(it, node, route, c);
                    }
                }
                V::Name(n) if !named_routes(it.p, n).is_empty() => {
                    let all = Self::members(it, n, c);
                    Self::serve(it, node, &all, c);
                }
                // `.{ .handler = &H.handle, .children = children }`
                V::Map(_) | V::Obj(_) => Self::written(it, node, &one, c),
                V::List(_) => Self::serve(it, node, &one, c),
                _ => {}
            }
        }
    }

    /// A route given field by field.
    fn written(it: &mut Interp<'_>, node: usize, v: &V, c: &Call<'_>) {
        let get = |name: &str| match v {
            V::Obj(o) => o.f.borrow().get(name).cloned().unwrap_or_default(),
            v => v.at(name),
        };
        let handler = get("handler");
        let children = get("children");
        if let Some(path) = get("path").text() {
            let methods = get("method").last().map(str::to_uppercase);
            let (file, line) = handler
                .fun()
                .map_or((c.file(), c.line), |f| (f.file, f.line));
            it.route(
                node,
                Route {
                    methods: methods.into_iter().collect(),
                    path: Ok(path),
                    file,
                    line,
                    handler,
                    guards: Vec::new(),
                    extra: V::Nil,
                },
            );
            return;
        }
        let guards = handler.fun().map(|f| Guard {
            name: Rc::clone(&f.name),
            v: handler.clone(),
        });
        let at = Ok(get("prefix").text().unwrap_or_default());
        if let V::Node(child) = it.child(node, at, guards.into_iter().collect(), c) {
            Self::serve(it, child, &children, c);
        }
    }

    fn one(it: &mut Interp<'_>, node: usize, r: &Rc<Rec>, c: &Call<'_>) {
        let number = |name: &str| match r.get(name) {
            V::Num(n) => u32::try_from(n).ok(),
            _ => None,
        };
        let path = path_in(r).unwrap_or_else(|| Err(source_of(c)));
        it.route(
            node,
            Route {
                methods: r.get("method").text().into_iter().collect(),
                path,
                file: number("file").unwrap_or(r.file),
                line: number("line").unwrap_or(r.line),
                handler: r.get("handler"),
                guards: Vec::new(),
                extra: V::Rec(Rc::clone(r)),
            },
        );
    }

    /// Routes that belong to a module of an application and those nobody was
    /// seen to serve.
    pub fn rest(&self, it: &mut Interp<'_>) {
        let p = it.p;
        let routes = |t: &Ty| t.is(&["[]"]) && t.args.first().is_some_and(|a| a.is(&["Route"]));
        let call = |env| Call {
            args: Vec::new(),
            xs: &[],
            gens: &[],
            env,
            line: 0,
        };
        let mut fields = Vec::new();
        for d in p.types.values().flatten() {
            for f in d.fields.iter().filter(|f| routes(&f.ty)) {
                if self.fw(p, d.file) == "tokamak" {
                    fields.extend(f.default.clone().map(|x| (d.file, x)));
                }
            }
        }
        fields.sort_by_key(|(file, x)| (*file, x.line));
        for (file, x) in fields {
            let c = call(it.outside(file));
            let v = it.eval(&x, &c.env);
            if let V::Node(node) = it.node("tokamak") {
                Self::serve(it, node, &v, &c);
            }
        }
        let served = it
            .nodes
            .iter()
            .any(|n| n.fw == "tokamak" && !n.items.is_empty());
        if served {
            return;
        }
        let mut globals: Vec<_> = p
            .globals
            .values()
            .flatten()
            .filter(|g| self.fw(p, g.file) == "tokamak")
            .collect();
        globals.sort_by_key(|g| (g.file, Rc::clone(&g.name)));
        let mut found = Vec::new();
        let mut inside = HashSet::new();
        for g in globals {
            let typed = g.ty.as_ref().is_some_and(|t| routes(t) || t.is(&["Route"]));
            let listed = g.ty.is_none()
                && g.value
                    .as_ref()
                    .is_some_and(|x| matches!(x.e, E::List(_) | E::Make(None, _)));
            if !typed && !listed {
                continue;
            }
            let v = it.global(g);
            if is_route(&v) || v.items().iter().any(is_route) {
                below(&v, &mut inside, 0);
                found.push((g, v));
            }
        }
        for (g, v) in found {
            // Part of another one.
            let part = |v: &V| place_of(v).is_some_and(|at| inside.contains(&at));
            if part(&v) || (!v.items().is_empty() && v.items().iter().all(part)) {
                continue;
            }
            let c = call(it.outside(g.file));
            if let V::Node(node) = it.node("tokamak") {
                it.nodes[node].loose = true;
                Self::serve(it, node, &v, &c);
            }
        }
    }
}

fn source_of(c: &Call<'_>) -> String {
    c.xs.first().map(|a| source(&a.v)).unwrap_or_default()
}

/// Where a value is kept, to know it again.
fn place_of(v: &V) -> Option<usize> {
    match v {
        V::Rec(r) => Some(Rc::as_ptr(r).cast::<()>() as usize),
        V::Map(m) => Some(Rc::as_ptr(m).cast::<()>() as usize),
        _ => None,
    }
}

/// The routes inside of a tree of them.
fn below(v: &V, out: &mut HashSet<usize>, depth: u8) {
    if depth > 40 {
        return;
    }
    let children = match v {
        V::Rec(r) => r.get("children"),
        V::Map(_) => v.at("children"),
        _ => V::Nil,
    };
    let inner = if is_route(v) { children } else { v.clone() };
    for one in inner.items() {
        if is_route(v) {
            out.extend(place_of(&one));
        }
        below(&one, out, depth + 1);
    }
}

fn is_route(v: &V) -> bool {
    match v {
        V::Rec(r) => matches!(r.tag, "route" | "group" | "files" | "ready"),
        V::Map(_) => !v.at("children").is_nil() || !v.at("handler").is_nil(),
        _ => false,
    }
}

/// Whether code compares something with a text that looks like a path.
fn compares(toks: &[Tok]) -> bool {
    toks.iter().enumerate().any(|(i, t)| {
        let asks = t
            .id()
            .is_some_and(|w| matches!(w, "eql" | "startsWith" | "startsWithIgnoreCase"));
        let with = toks.get(i + 1).filter(|g| asks && g.group("("));
        let hit = with.is_some_and(|g| {
            g.kids()
                .iter()
                .any(|k| k.text().is_some_and(|s| s.starts_with('/')))
        });
        hit || compares(t.kids())
    })
}

impl Host for ZigHost {
    fn words(&self) -> &[&'static str] {
        &[
            "Router",
            "Server",
            "Group",
            "Listener",
            "HttpListener",
            "Endpoint",
            "App",
            "Route",
            "EndpointListener",
            "SimpleEndpointListener",
            "HttpRequestFn",
            "SimpleEndpoint",
            "handle_func",
            "handle_func_unbound",
            "tokamak",
            "tk",
            "anytype",
        ]
    }

    fn typed(&self) -> bool {
        true
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        match name {
            "@import" => {
                let target = c.arg(0).text()?;
                let stem = target.strip_suffix(".zig").unwrap_or(&target);
                let dirs: Vec<&str> = stem
                    .split('/')
                    .filter(|d| !matches!(*d, "." | ".."))
                    .collect();
                // A file that is a type, or a module.
                return Some(V::Name(Rc::from(dirs.join(".").as_str())));
            }
            "@as" | "@constCast" | "@ptrCast" | "@alignCast" => return Some(c.last()),
            _ => {}
        }
        if let Some(short) = name.strip_prefix('.') {
            // `.get("/", hello)`: a function of the type that is expected.
            return (self.fw(it.p, c.file()) == "tokamak")
                .then(|| Self::tokamak(it, short, c))
                .flatten();
        }
        self.library(it, name, c)
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        match on {
            V::Name(base) => {
                return self.library(it, &format!("{base}.{name}"), c);
            }
            V::Rec(r) if r.tag == "scheme" => return Some(on.clone()),
            V::Rec(r) if r.tag == "kind" && name.starts_with("init") => {
                match r.get("name").text().as_deref() {
                    Some("server") => {
                        let v = it.node("http.zig");
                        for g in crate::langs::tokens::eval::kept(r, "guards") {
                            it.guard_added(v.node()?, g);
                        }
                        return Some(v);
                    }
                    Some("app") => return Some(it.node("zap")),
                    Some("passed") => {
                        let v = it.node("zap");
                        Self::register(it, v.node()?, &c.arg(0), Vec::new(), c);
                        return Some(v);
                    }
                    _ => {}
                }
                // The value that checks says more than its type.
                let with = match c.arg(1) {
                    v @ V::Rec(_) => v,
                    _ => r.get("with"),
                };
                return Some(it.rec("guarded", c, vec![("ep", c.arg(0)), ("with", with)]));
            }
            V::Rec(r) if r.tag == "guarded" || r.tag == "endpoint" => return Some(on.clone()),
            _ => {}
        }
        let node = on.node()?;
        match it.fw(node) {
            "http.zig" => Self::httpz_method(it, node, name, c),
            "zap" => Self::zap_method(it, node, name, c),
            "jetzig" if name == "route" => {
                let module = c.arg(2);
                let action = c.arg(3).last().unwrap_or("").to_owned();
                let handler = match &module {
                    V::Name(m) => it.p.func(Some(m), &action, u32::MAX).cloned(),
                    V::Obj(o) => it.p.method(&o.ty, &action).cloned(),
                    _ => None,
                };
                let handler = handler.map(|f| it.fun(&f)).unwrap_or_default();
                it.route(
                    node,
                    Route {
                        methods: c.arg(0).last().map(str::to_uppercase).into_iter().collect(),
                        path: c.path(1),
                        file: c.file(),
                        line: c.line,
                        handler,
                        guards: Vec::new(),
                        extra: V::Nil,
                    },
                );
                Some(V::Nil)
            }
            _ => None,
        }
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        let ty = ty.inside(&["?", "!"]);
        let own =
            it.p.decl(&ty.name, file)
                .is_some_and(|d| d.kind == Kind::Struct);
        if own {
            return None;
        }
        let fw = self.fw(it.p, file);
        let router = match fw {
            "http.zig" => ty.is(&["Router", "Server", "Group"]),
            "zap" => {
                ty.is(&[
                    "Router",
                    "Listener",
                    "EndpointListener",
                    "SimpleEndpointListener",
                ]) || (ty.name.contains("HashMap")
                    && ty.args.iter().any(|a| a.is(&["HttpRequestFn"])))
            }
            "jetzig" => ty.is(&["App"]),
            _ => false,
        };
        router.then(|| it.node(fw))
    }

    fn part(&self, _: &str, name: &str) -> bool {
        matches!(name, "router" | "listener" | "app")
    }
}
