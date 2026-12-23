//! What the routers of the Swift frameworks mean.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::langs::tokens::eval::{join, kept, packed, Guard, Host, Interp, Route};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::out::authy;
use crate::langs::tokens::syn::{Func, Kind, Program, Ty, E};
use crate::langs::tokens::value::{callee, source, Call, Path, V};

const NAMES: &[(&str, &[&str])] = &[
    ("vapor", &["Vapor", "Routing"]),
    (
        "hummingbird",
        &["Hummingbird", "HummingbirdRouter", "HummingbirdFoundation"],
    ),
    ("kitura", &["Kitura"]),
    (
        "perfect",
        &["PerfectHTTP", "PerfectHTTPServer", "PerfectLib"],
    ),
];

pub(crate) struct SwiftHost {
    /// The framework most files import, for those that import none.
    main: &'static str,
    /// Middleware for the routes added to a router from now on; with a path,
    /// only for those below it.
    later: RefCell<HashMap<usize, Vec<(String, Guard)>>>,
}

/// A verb of a router, also the rare ones.
fn verb(name: &str) -> Option<String> {
    method_name(name).or_else(|| match name {
        "trace" | "Trace" | "TRACE" => Some("TRACE".to_owned()),
        "connect" | "CONNECT" => Some("CONNECT".to_owned()),
        _ => None,
    })
}

/// A method written as `.GET` or `HTTPMethod.get`, or as text.
fn stated(v: &V) -> Vec<String> {
    let word = |v: &V| {
        let last = v.last()?;
        // `.PURGE`, a method the program declares itself
        let own = last.len() > 1 && last.chars().all(|c| c.is_ascii_uppercase() || c == '-');
        verb(last).or_else(|| Some(last.to_uppercase()).filter(|_| own || v.as_str().is_some()))
    };
    v.items().iter().filter_map(word).collect()
}

pub(super) fn imported(p: &Program, file: u32) -> Option<&'static str> {
    NAMES
        .iter()
        .find(|(_, words)| p.uses(file, words))
        .map(|(fw, _)| *fw)
}

/// The files below a folder, served under a path.
fn files_below(path: Path) -> Path {
    path.map(|p| format!("{}/**", p.trim_end_matches('/')))
}

struct New {
    methods: Vec<String>,
    path: Path,
    handler: V,
    guards: Vec<Guard>,
}

impl SwiftHost {
    pub fn new(p: &Program) -> Self {
        let mut count: HashMap<&'static str, usize> = HashMap::new();
        for file in 0..p.files.len() {
            if let Some(fw) = imported(p, file as u32) {
                *count.entry(fw).or_default() += 1;
            }
        }
        let main = NAMES
            .iter()
            .map(|(fw, _)| *fw)
            .max_by_key(|fw| count.get(fw).copied().unwrap_or(0))
            .filter(|fw| count.contains_key(fw))
            .unwrap_or("");
        Self {
            main,
            later: RefCell::new(HashMap::new()),
        }
    }

    fn fw(&self, p: &Program, file: u32) -> &'static str {
        imported(p, file).unwrap_or(self.main)
    }

    fn router(&self, p: &Program, name: &str, file: u32) -> Option<&'static str> {
        let own = p.decl(name, file).is_some_and(|d| d.kind == Kind::Struct);
        if own {
            return None;
        }
        let fw = self.fw(p, file);
        let known: &[&str] = match fw {
            "vapor" => &[
                "Application",
                "RoutesBuilder",
                "Routes",
                "Router",
                "EngineRouter",
            ],
            "hummingbird" => &[
                "Router",
                "RouterGroup",
                "RouteCollection",
                "RouterMethods",
                "HBApplication",
                "HBRouter",
                "HBRouterBuilder",
                "HBRouterGroup",
                "HBRouterMethods",
                "BasicRouter",
            ],
            "kitura" => &["Router"],
            "perfect" => &["Routes", "TRoutes"],
            _ => &[],
        };
        known.contains(&name).then_some(fw)
    }

    fn add(&self, it: &mut Interp<'_>, node: usize, new: New, c: &Call<'_>) -> V {
        let extra = it.rec("route", c, Vec::new());
        let mut guards: Vec<Guard> = Vec::new();
        if let Some(later) = self.later.borrow().get(&node) {
            let path = new.path.clone().unwrap_or_default();
            let path = join("", &path);
            guards.extend(
                later
                    .iter()
                    .filter(|(at, _)| at.is_empty() || path.starts_with(at.as_str()))
                    .map(|(_, g)| g.clone()),
            );
        }
        guards.extend(new.guards);
        it.route(
            node,
            Route {
                methods: new.methods,
                path: new.path,
                file: c.file(),
                line: c.line,
                handler: new.handler,
                guards,
                extra: extra.clone(),
            },
        );
        extra
    }

    /// The methods a route is said to have. One that is made while the program
    /// runs is no reason to list the route for all of them.
    fn told_methods(it: &mut Interp<'_>, given: &V, c: &Call<'_>) -> Option<Vec<String>> {
        let methods = stated(given);
        if methods.is_empty() {
            let text =
                c.xs.iter()
                    .map(|a| source(&a.v))
                    .collect::<Vec<_>>()
                    .join(", ");
            it.look(
                c.file(),
                c.line,
                text,
                "The HTTP method of this route is only known at run time.",
            );
            return None;
        }
        Some(methods)
    }

    fn mark(extra: &V, name: &'static str, v: V) {
        if let V::Rec(r) = extra {
            r.set(name, v);
        }
    }

    /// Middleware for what is added from now on.
    fn from_now(&self, node: usize, at: &str, guards: Vec<Guard>) {
        let mut later = self.later.borrow_mut();
        let all = later.entry(node).or_default();
        all.extend(guards.into_iter().map(|g| (at.to_owned(), g)));
    }

    /// The guards a router that is mounted now has already.
    fn so_far(&self, node: usize) -> Vec<Guard> {
        self.later
            .borrow()
            .get(&node)
            .into_iter()
            .flatten()
            .filter(|(at, _)| at.is_empty())
            .map(|(_, g)| g.clone())
            .collect()
    }

    // ----- Vapor -----

    fn vapor(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let on = V::Node(node);
        match name {
            "on" | "webSocket" => {
                let (path, handler, _) = vapor_parts(it, c, usize::from(name == "on"));
                let methods = if name == "on" {
                    match Self::told_methods(it, &c.arg(0), c) {
                        Some(methods) => methods,
                        None => return Some(V::Nil),
                    }
                } else {
                    vec!["GET".to_owned()]
                };
                let new = New {
                    methods,
                    path,
                    handler,
                    guards: Vec::new(),
                };
                let extra = self.add(it, node, new, c);
                if name == "webSocket" {
                    Self::mark(&extra, "socket", V::Bool(true));
                }
                Some(extra)
            }
            "group" | "grouped" => {
                let (path, build, guards) = vapor_parts(it, c, 0);
                let child = it.child(node, path, guards, c);
                if name == "grouped" {
                    return Some(child);
                }
                it.apply(&build, vec![child]);
                Some(on)
            }
            "register" => {
                let collection = c.arg(0);
                if it.send(&collection, "boot", vec![on.clone()]).is_none() {
                    let text = c.xs.first().map(|a| source(&a.v)).unwrap_or_default();
                    it.look(
                        c.file(),
                        c.line,
                        format!("register({text})"),
                        "The routes of this collection were not found.",
                    );
                }
                Some(on)
            }
            "use" => {
                let guards = it.guards(c, 0);
                it.nodes[node].guards.extend(guards);
                Some(on)
            }
            _ => {
                let method = verb(name)?;
                let (path, handler, rest) = vapor_parts(it, c, 0);
                // A route takes nothing but its path and its handler.
                let path = match rest.first() {
                    Some(g) => Err(format!("<{}>", g.name)),
                    None => path,
                };
                let content = c.args.iter().find_map(|(_, v)| match v {
                    V::Name(n) => n.strip_suffix(".self").map(|n| V::Name(Rc::from(n))),
                    _ => None,
                });
                let new = New {
                    methods: vec![method],
                    path,
                    handler,
                    guards: Vec::new(),
                };
                let extra = self.add(it, node, new, c);
                Self::mark(&extra, "content", content.unwrap_or_default());
                Some(extra)
            }
        }
    }

    // ----- Hummingbird -----

    fn hummingbird(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let on = V::Node(node);
        let path = first_path(c);
        match name {
            "on" | "ws" => {
                let methods = if name == "ws" {
                    vec!["GET".to_owned()]
                } else {
                    match Self::told_methods(it, &c.named("method").unwrap_or_default(), c) {
                        Some(methods) => methods,
                        None => return Some(on),
                    }
                };
                let new = New {
                    methods,
                    path,
                    handler: c.last(),
                    guards: Vec::new(),
                };
                let extra = self.add(it, node, new, c);
                if name == "ws" {
                    Self::mark(&extra, "socket", V::Bool(true));
                }
            }
            "group" => return Some(it.child(node, path, self.so_far(node), c)),
            "add" | "addMiddleware" => {
                if let Some(V::Node(child)) = c.named("routes") {
                    it.mount(node, path, child, self.so_far(node), c);
                    return Some(on);
                }
                let files =
                    c.xs.first()
                        .filter(|a| callee(&a.v).ends_with("FileMiddleware"));
                if let Some(files) = files {
                    let at = match &files.v.e {
                        E::Call(_, args) => args
                            .iter()
                            .find(|a| a.label.as_deref() == Some("urlBasePath")),
                        _ => None,
                    };
                    let at = match at.map(|a| (it.eval(&a.v, &c.env), source(&a.v))) {
                        None => Ok(String::new()),
                        Some((V::Str(s), _)) => Ok(s.to_string()),
                        Some((_, text)) => Err(text),
                    };
                    let new = New {
                        methods: vec!["GET".to_owned()],
                        path: files_below(at),
                        handler: V::Nil,
                        guards: Vec::new(),
                    };
                    let extra = self.add(it, node, new, c);
                    Self::mark(&extra, "files", V::Bool(true));
                    return Some(on);
                }
                let guards = if name == "addMiddleware" {
                    guards_of(it.gather(&c.last(), Vec::new()))
                } else {
                    it.guards(c, 0)
                };
                self.from_now(node, "", guards);
            }
            "addRoutes" => match c.arg(0) {
                V::Node(child) => {
                    let at = match c.named("atPath") {
                        Some(v) => c.path_of(1, &v),
                        None => Ok(String::new()),
                    };
                    it.mount(node, at, child, self.so_far(node), c);
                }
                _ => {
                    let text = c.xs.first().map(|a| source(&a.v)).unwrap_or_default();
                    it.look(
                        c.file(),
                        c.line,
                        format!("addRoutes({text})"),
                        "The routes of this collection were not found.",
                    );
                }
            },
            _ => {
                let new = New {
                    methods: vec![verb(name)?],
                    path,
                    handler: c.last(),
                    guards: Vec::new(),
                };
                self.add(it, node, new, c);
            }
        }
        Some(on)
    }

    /// The routes, groups and middleware a result builder lists.
    fn build(&self, it: &mut Interp<'_>, node: usize, build: &V, c: &Call<'_>) {
        let all = it.gather(build, Vec::new());
        self.place(it, node, all, c, 0);
    }

    fn place(&self, it: &mut Interp<'_>, node: usize, all: Vec<V>, c: &Call<'_>, depth: u8) {
        for v in all {
            match &v {
                // A controller lists its routes in its body.
                V::Obj(o) if depth < 8 && it.p.is_a(&o.ty, &["RouterController"]) => {
                    let inner = it.gather_of(&v, "body").unwrap_or_default();
                    self.place(it, node, inner, c, depth + 1);
                }
                V::Rec(r) if r.tag == "built" => {
                    let new = New {
                        methods: r
                            .get("methods")
                            .items()
                            .iter()
                            .filter_map(V::text)
                            .collect(),
                        path: match r.get("path") {
                            V::Str(s) => Ok(s.to_string()),
                            V::Name(e) => Err(e.to_string()),
                            _ => Ok(String::new()),
                        },
                        handler: r.get("handler"),
                        guards: kept(r, "guards"),
                    };
                    let at = Call {
                        args: Vec::new(),
                        xs: &[],
                        gens: &[],
                        env: Rc::clone(&c.env),
                        line: r.line,
                    };
                    self.add(it, node, new, &at);
                }
                V::Node(child) => {
                    let guards = self.so_far(node);
                    it.mount(node, Ok(String::new()), *child, guards, c);
                }
                V::Nil | V::Null | V::Bool(_) | V::Num(_) => {}
                _ => self.from_now(node, "", guards_of(vec![v])),
            }
        }
    }

    /// `Get("/x") { .. }` and `Route(.get, "/x") { .. }`.
    fn built(it: &mut Interp<'_>, methods: Vec<String>, at: usize, c: &Call<'_>) -> V {
        let path = match c.args.get(at) {
            Some((None, v)) if !matches!(v, V::Fun(..)) => match c.path_of(at, v) {
                Ok(p) => V::str(&p),
                Err(e) => V::Name(Rc::from(e.as_str())),
            },
            _ => V::str(""),
        };
        let mut handler = c.last();
        let mut guards = Vec::new();
        let staged = handler
            .fun()
            .is_some_and(|f| f.src.iter().any(|t| t.is("Handle")));
        if staged {
            // Middleware before the handler itself.
            for v in it.gather(&handler.clone(), Vec::new()) {
                match v.rec("handle") {
                    Some(r) => handler = r.get("f"),
                    None => guards.extend(guards_of(vec![v])),
                }
            }
        }
        let methods = V::list(methods.iter().map(|m| V::str(m)).collect());
        let guards = V::list(guards.iter().map(packed).collect());
        let fields = vec![
            ("path", path),
            ("handler", handler),
            ("methods", methods),
            ("guards", guards),
        ];
        it.rec("built", c, fields)
    }

    // ----- Kitura -----

    fn kitura(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let on = V::Node(node);
        let path = first_path(c);
        if name == "route" {
            return Some(it.child(node, path, self.so_far(node), c));
        }
        let methods = match name {
            "all" => Vec::new(),
            _ => vec![verb(name)?],
        };
        let from = c
            .args
            .iter()
            .position(|(l, _)| l.as_deref() == Some("middleware"));
        if let Some(from) = from {
            let at = path.unwrap_or_default();
            for i in from..c.args.len() {
                let files =
                    c.xs.get(i)
                        .is_some_and(|a| callee(&a.v).ends_with("StaticFileServer"));
                if files {
                    let new = New {
                        methods: vec!["GET".to_owned()],
                        path: files_below(Ok(at.clone())),
                        handler: V::Nil,
                        guards: Vec::new(),
                    };
                    let extra = self.add(it, node, new, c);
                    Self::mark(&extra, "files", V::Bool(true));
                } else {
                    let below = at.trim_end_matches(['/', '*']);
                    self.from_now(node, below, it.guards(c, i));
                }
            }
            return Some(on);
        }
        // Handlers run one after the other; what stands before the last one
        // guards it.
        let first =
            usize::from(matches!(c.args.first(), Some((None, v)) if !matches!(v, V::Fun(..))));
        let mut guards = Vec::new();
        for i in first..c.args.len().saturating_sub(1) {
            if c.args[i].0.as_deref() != Some("allowPartialMatch") {
                guards.extend(it.guards(c, i));
            }
        }
        let handler = c.last();
        let method = methods.first().map_or("", |m| m.as_str());
        let typed = handler.fun().is_some_and(|f| codable(f));
        let id = typed && handler.fun().is_some_and(|f| takes_id(it.p, f, method));
        let path = path.map(|p| {
            if id {
                format!("{}/:id", p.trim_end_matches('/'))
            } else {
                p
            }
        });
        let new = New {
            methods,
            path,
            handler,
            guards,
        };
        let extra = self.add(it, node, new, c);
        Self::mark(&extra, "codable", V::Bool(typed));
        Some(on)
    }

    // ----- Perfect -----

    fn perfect(&self, it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        if name != "add" {
            return None;
        }
        if c.named("uri").or_else(|| c.named("uris")).is_some() {
            let r = Self::perfect_route(it, c);
            self.perfect_add(it, node, &r, c);
            return Some(V::Node(node));
        }
        for (_, v) in &c.args {
            for v in v.items() {
                self.perfect_add(it, node, &v, c);
            }
        }
        Some(V::Node(node))
    }

    fn perfect_add(&self, it: &mut Interp<'_>, node: usize, v: &V, c: &Call<'_>) {
        match v {
            V::Node(child) => it.mount(node, Ok(String::new()), *child, Vec::new(), c),
            V::Rec(r) if r.tag == "built" => {
                for path in r.get("paths").items() {
                    let new = New {
                        methods: r
                            .get("methods")
                            .items()
                            .iter()
                            .filter_map(V::text)
                            .collect(),
                        path: match &path {
                            V::Str(s) => Ok(s.to_string()),
                            V::Name(e) => Err(e.to_string()),
                            _ => Err(String::new()),
                        },
                        handler: r.get("handler"),
                        guards: Vec::new(),
                    };
                    let extra = self.add(it, node, new, c);
                    Self::mark(&extra, "files", r.get("files"));
                }
            }
            _ => {}
        }
    }

    /// `Route(method: .get, uri: "/x", handler: f)` and its other forms.
    fn perfect_route(it: &mut Interp<'_>, c: &Call<'_>) -> V {
        let stated_methods = c.named("method").or_else(|| c.named("methods"));
        // Without a method it answers to all of them.
        let methods = match stated_methods {
            Some(v) => match Self::told_methods(it, &v, c) {
                Some(methods) => methods,
                None => return V::Nil,
            },
            None => Vec::new(),
        };
        let at = c
            .args
            .iter()
            .position(|(l, _)| matches!(l.as_deref(), Some("uri" | "uris")));
        let paths = at.map_or_else(Vec::new, |i| match c.arg(i) {
            v @ (V::Str(_) | V::List(_)) => v.items(),
            v => vec![V::Name(Rc::from(
                c.path_of(i, &v).unwrap_or_else(|e| e).as_str(),
            ))],
        });
        let methods = V::list(methods.iter().map(|m| V::str(m)).collect());
        // `StaticFileHandler(documentRoot: "./web").handleRequest`
        let files = c.xs.iter().any(|a| match &a.v.e {
            E::Dot(Some(on), name, _) => {
                &**name == "handleRequest" && callee(on).ends_with("StaticFileHandler")
            }
            _ => false,
        });
        let fields = vec![
            ("methods", methods),
            ("paths", V::list(paths)),
            ("files", V::Bool(files)),
            ("handler", c.named("handler").unwrap_or_else(|| c.last())),
        ];
        it.rec("built", c, fields)
    }

    fn made(&self, it: &mut Interp<'_>, fw: &'static str, c: &Call<'_>) -> V {
        let v = it.node(fw);
        let Some(node) = v.node() else { return v };
        if fw == "perfect" {
            if let Some(at) = c.named("baseUri") {
                it.nodes[node].at = c.path_of(0, &at);
            }
            let handler = c
                .args
                .iter()
                .position(|(l, _)| l.as_deref() == Some("handler"));
            if let Some(i) = handler {
                let guards = it.guards(c, i);
                it.nodes[node].guards.extend(guards);
            }
            for one in c.plain().iter().flat_map(V::items) {
                self.perfect_add(it, node, &one, c);
            }
        }
        v
    }
}

/// Path, last function and middleware of a Vapor call.
fn vapor_parts(it: &Interp<'_>, c: &Call<'_>, from: usize) -> (Path, V, Vec<Guard>) {
    let mut path = String::new();
    let mut unknown = None;
    let mut handler = V::Nil;
    let mut guards = Vec::new();
    let last = c.args.len().saturating_sub(1);
    for (i, (label, v)) in c.args.iter().enumerate().skip(from) {
        let label = label.as_deref();
        let given = matches!(
            label,
            Some("use" | "handler" | "configure" | "onUpgrade" | "closure")
        );
        let trailing = i == last && matches!(c.xs[i].v.e, E::Fun(_));
        if given || trailing {
            handler = v.clone();
            continue;
        }
        if !matches!(label, None | Some("at" | "path")) {
            continue;
        }
        for one in v.items() {
            match &one {
                V::Str(s) => push(&mut path, s),
                V::Name(n) if n.ends_with(".parameter") => {
                    // The type names the parameter in Vapor 3.
                    let of = n.trim_end_matches(".parameter");
                    let of = of.rsplit('.').next().unwrap_or(of).to_lowercase();
                    push(&mut path, &format!(":{of}"));
                }
                V::Name(n) if matches!(&**n, ".anything" | "any") => push(&mut path, "*"),
                V::Name(n) if matches!(&**n, ".catchall" | "all") => push(&mut path, "**"),
                V::Name(n) if n.ends_with(".self") => {}
                _ => {}
            }
        }
        let named = matches!(v, V::Name(n) if n.ends_with(".parameter") || n.ends_with(".self")
            || matches!(&**n, ".anything" | ".catchall" | "any" | "all"));
        let texts = !v.items().is_empty() && v.items().iter().all(|v| matches!(v, V::Str(_)));
        let variable = matches!(
            c.xs[i].v.e,
            E::Name(..) | E::Dot(..) | E::Index(..) | E::Cat(..)
        );
        if named || texts || matches!(v, V::List(l) if l.is_empty()) {
            continue;
        }
        if matches!(v, V::Nil) && variable {
            unknown = Some(source(&c.xs[i].v));
        } else {
            guards.extend(it.guards(c, i));
        }
    }
    let path = match unknown {
        Some(text) => Err(format!("{path}/<{text}>")),
        None => Ok(path),
    };
    (path, handler, guards)
}

fn push(path: &mut String, part: &str) {
    if !path.is_empty() {
        path.push('/');
    }
    path.push_str(part.trim_matches('/'));
}

/// The path before the handler; empty when there is none.
fn first_path(c: &Call<'_>) -> Path {
    match c.args.first() {
        Some((_, V::Fun(..))) | None => Ok(String::new()),
        Some((None, v)) => c.path_of(0, v),
        Some(_) => Ok(String::new()),
    }
}

fn guards_of(all: Vec<V>) -> Vec<Guard> {
    all.into_iter()
        .map(|v| {
            let name = match &v {
                V::Obj(o) => Rc::clone(&o.ty),
                V::Name(n) => Rc::clone(n),
                V::Rec(r) => Rc::from(r.get("name").as_str().unwrap_or("")),
                V::Fun(f, _) => Rc::clone(&f.name),
                _ => Rc::from(""),
            };
            Guard { name, v }
        })
        .collect()
}

/// Whether a Kitura handler takes and gives values instead of the request.
fn codable(f: &Func) -> bool {
    let raw = f
        .params
        .iter()
        .any(|p| p.ty.is(&["RouterRequest", "RouterResponse"]));
    let ends = f.params.last().is_some_and(|p| p.ty.is(&["fn"]));
    !raw && ends && !f.params[0].ty.name.is_empty()
}

/// Whether the path goes on with the identifier the handler takes.
fn takes_id(p: &Program, f: &Func, method: &str) -> bool {
    let values: Vec<&Ty> = f
        .params
        .iter()
        .map(|p| &p.ty)
        .filter(|t| !t.is(&["fn"]) && !typed_middleware(p, t))
        .collect();
    match method {
        "PUT" | "PATCH" => values.len() > 1,
        "GET" | "DELETE" => values
            .first()
            .is_some_and(|t| t.is(&["Int", "String", "UUID"]) || p.is_a(&t.name, &["Identifier"])),
        _ => false,
    }
}

pub(super) fn typed_middleware(p: &Program, t: &Ty) -> bool {
    let known = [
        "TypeSafeMiddleware",
        "TypeSafeCredentials",
        "TypeSafeHTTPBasic",
        "TypeSafeJWT",
        "TypeSafeFacebookToken",
        "TypeSafeGoogleToken",
        "TypeSafeSession",
        "JWT",
    ];
    p.is_a(&t.name, &known)
}

impl Host for SwiftHost {
    /// A controller lists its routes in its body, which the router reads.
    fn read_by_owner(&self, p: &Program, f: &Func) -> bool {
        let owner = f.owner.as_deref();
        &*f.name == "body" && owner.is_some_and(|o| p.is_a(o, &["RouterController"]))
    }

    fn words(&self) -> &[&'static str] {
        &[
            "Application",
            "RoutesBuilder",
            "RouteCollection",
            "EngineRouter",
            "Router",
            "RouterGroup",
            "RouterBuilder",
            "RouteGroup",
            "HBApplication",
            "HBRouterBuilder",
            "HBRouterGroup",
            "HBRouterMethods",
            "RouterMethods",
            "Routes",
            "TRoutes",
            "Route",
        ]
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let last = name.rsplit('.').next()?;
        match name {
            ".parameter" => return Some(V::str(&format!(":{}", c.arg(0).text()?))),
            ".constant" => return Some(c.arg(0)),
            ".RAW" | ".OTHER" | ".custom" => return Some(c.arg(0)),
            // `.init("PURGE")!`: a method or the name of a header.
            ".init" if c.args.len() == 1 && matches!(c.args[0], (None, V::Str(_))) => {
                return Some(c.arg(0));
            }
            _ => {}
        }
        let own =
            it.p.decl(last, c.file())
                .is_some_and(|d| d.kind == Kind::Struct);
        if own {
            return None;
        }
        let fw = self.fw(it.p, c.file());
        if last == "PathComponent" {
            return Some(c.arg(0));
        }
        if fw == "hummingbird" {
            match last {
                "Method" if c.args.len() == 1 => return Some(c.arg(0)),
                // The application serves the router it is given.
                "Application" => return c.named("router").filter(|v| v.node().is_some()),
                "RouterBuilder" | "RouteGroup" => {
                    let v = it.node(fw);
                    let node = v.node()?;
                    if last == "RouteGroup" {
                        it.nodes[node].at = first_path(c);
                    }
                    let build = c.last();
                    self.build(it, node, &build, c);
                    return Some(v);
                }
                "Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" => {
                    return Some(Self::built(it, vec![last.to_uppercase()], 0, c));
                }
                "Route" => {
                    let Some(methods) = Self::told_methods(it, &c.arg(0), c) else {
                        return Some(V::Nil);
                    };
                    return Some(Self::built(it, methods, 1, c));
                }
                "Handle" => return Some(it.rec("handle", c, vec![("f", c.last())])),
                _ => {}
            }
        }
        if fw == "perfect" && matches!(last, "Route" | "TRoute") {
            return Some(Self::perfect_route(it, c));
        }
        if let Some(fw) = self.router(it.p, last, c.file()) {
            return Some(self.made(it, fw, c));
        }
        // Middleware from a library keeps its name.
        let lower = last.to_ascii_lowercase();
        let known = it.p.func(None, last, c.file()).is_some();
        let holds = c.args.iter().any(|(_, v)| v.node().is_some());
        let guards = last.starts_with(char::is_uppercase)
            && (lower.ends_with("middleware") || lower.contains("credentials") || authy(&lower));
        (guards && !known && !holds).then(|| it.rec("made", c, vec![("name", V::str(last))]))
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        match on {
            V::Rec(r) if r.tag == "route" => {
                match name {
                    "description" => r.set("summary", c.arg(0)),
                    "openAPI" => {
                        for label in ["summary", "description"] {
                            if let Some(v) = c.named(label) {
                                r.set(label, v);
                            }
                        }
                    }
                    _ => {}
                }
                return Some(on.clone());
            }
            // `credentials.register(plugin: CredentialsHTTPBasic(..))`
            V::Rec(r) if r.tag == "made" && name == "register" => {
                if let Some(a) = c.xs.first() {
                    r.set("name", V::str(&callee(&a.v)));
                }
                return Some(on.clone());
            }
            // Only known when the program runs.
            V::Name(n) if &**n == "Environment" && name == "get" => return Some(V::Nil),
            // `HTTPRequest.Method("PURGE")!`
            V::Name(_) if name == "Method" && c.args.len() == 1 => return Some(c.arg(0)),
            // `EngineRouter.default()`, `Application.make(..)`
            V::Name(n) if matches!(name, "default" | "make" | "init") => {
                let fw = self.router(it.p, n, c.file())?;
                return Some(self.made(it, fw, c));
            }
            // `User.guardMiddleware()`, `Token.authenticator()`
            V::Name(_) | V::Obj(_)
                if name.ends_with("iddleware") || name.ends_with("uthenticator") =>
            {
                let of = match on {
                    V::Name(n) => n.to_string(),
                    V::Obj(o) => o.ty.to_string(),
                    _ => String::new(),
                };
                if it.p.method(&of, name).is_some() {
                    return None;
                }
                let name = V::str(&format!("{of}.{name}"));
                return Some(it.rec("made", c, vec![("name", name)]));
            }
            _ => {}
        }
        let node = on.node()?;
        match it.fw(node) {
            "vapor" => self.vapor(it, node, name, c),
            "hummingbird" => self.hummingbird(it, node, name, c),
            "kitura" => self.kitura(it, node, name, c),
            "perfect" => self.perfect(it, node, name, c),
            _ => None,
        }
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        let ty = ty.inside(&["?"]);
        self.router(it.p, &ty.name, file).map(|fw| it.node(fw))
    }

    fn assign(&self, _: &mut Interp<'_>, on: &V, _: &str, _: &V) -> bool {
        matches!(on, V::Node(_))
    }

    fn part(&self, _: &str, name: &str) -> bool {
        matches!(
            name,
            "routes" | "router" | "middleware" | "middlewares" | "self"
        )
    }
}
