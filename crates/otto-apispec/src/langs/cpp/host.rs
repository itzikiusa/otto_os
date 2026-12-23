//! What the routers of the C++ frameworks mean.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::schema::macros;
use crate::langs::tokens::eval::{join, kept, packed, Guard, Host, Interp, Item, Route};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::Tok;
use crate::langs::tokens::syn::{walk, Arg, Kind, Program, Ty, E, X};
use crate::langs::tokens::value::{Call, Path, Rec, V};

/// Verbs named by an expression such as `{Get, Post}`, `"GET"_method` or
/// `any_of_methods(http_method_get(), http_method_head())`.
pub(super) fn methods_in(x: &X) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    walk(x, &mut |x| {
        let word = match &x.e {
            E::Str(s) => Some(s.to_string()),
            E::Name(..) | E::Dot(..) => x.path(),
            _ => None,
        };
        let Some(word) = word else { return };
        let last = word.rsplit('.').next().unwrap_or("");
        let last = last.rsplit('_').find(|p| !p.is_empty()).unwrap_or("");
        // A method of the program's own, such as `"PURGE"_method`.
        let own = || {
            let written = matches!(&x.e, E::Str(s) if s.len() > 2 && s.bytes().all(|b| b.is_ascii_uppercase()));
            written.then(|| word.clone())
        };
        if let Some(m) = method_name(last).or_else(own).filter(|m| !out.contains(m)) {
            out.push(m);
        }
    });
    out
}

/// The path of an address such as `http://0.0.0.0:80/api`.
fn path_of_address(address: &str) -> String {
    let rest = address.split_once("://").map_or(address, |(_, r)| r);
    if !address.contains("://") && address.starts_with('/') {
        return address.to_owned();
    }
    rest.find('/')
        .map_or(String::new(), |at| rest[at..].to_owned())
}

#[derive(Default)]
pub(crate) struct CppHost {
    /// Routers that exist once in a program.
    single: RefCell<HashMap<&'static str, usize>>,
    /// oat++ controllers that were added to a router.
    pub(super) added: RefCell<HashSet<Rc<str>>>,
    /// Where the address of a listener is written.
    places: RefCell<HashMap<usize, (u32, u32)>>,
}

/// Everything about a new route but its router.
struct New {
    methods: Vec<String>,
    path: Path,
    handler: V,
    guards: Vec<Guard>,
    extra: V,
}

impl New {
    fn of(methods: Vec<String>, path: Path, handler: V) -> Self {
        Self {
            methods,
            path,
            handler,
            guards: Vec::new(),
            extra: V::Nil,
        }
    }
}

fn add(it: &mut Interp<'_>, node: usize, new: New, file: u32, line: u32) {
    it.route(
        node,
        Route {
            methods: new.methods,
            path: new.path,
            file,
            line,
            handler: new.handler,
            guards: new.guards,
            extra: new.extra,
        },
    );
}

impl CppHost {
    /// The one router of a framework that has only one, or whose routers could
    /// not be told apart.
    pub(super) fn one(&self, it: &mut Interp<'_>, fw: &'static str) -> usize {
        if let Some(n) = self.single.borrow().get(fw) {
            return *n;
        }
        let n = it.node(fw).node().unwrap_or(0);
        self.single.borrow_mut().insert(fw, n);
        n
    }

    /// The framework whose router this type is.
    fn router(p: &Program, ty: &Ty, file: u32) -> Option<&'static str> {
        let from = |names: &[&str]| {
            ty.path.split('.').any(|part| names.contains(&part)) || p.uses(file, names)
        };
        let own = p
            .decl(&ty.name, file)
            .is_some_and(|d| d.kind == Kind::Struct && !ty.path.contains('.'));
        if own {
            return None;
        }
        Some(match ty.name.as_str() {
            "SimpleApp" | "Crow" | "App" | "Blueprint" if from(&["crow"]) => "crow",
            "Server" | "SSLServer" if from(&["httplib"]) => "cpp-httplib",
            "express_router_t"
            | "easy_parser_router_t"
            | "generic_express_router_t"
            | "generic_easy_parser_router_t" => "restinio",
            "http_listener" => "cpprestsdk",
            "Router" if from(&["Pistache", "Rest"]) => "pistache",
            "Description" if from(&["Pistache", "Rest"]) => "pistache",
            "http_api" | "api" if from(&["li"]) => "lithium",
            "HttpRouter" if from(&["oatpp"]) => "oat++",
            "HttpAppFramework" => "drogon",
            "Service" if from(&["restbed"]) => "restbed",
            _ => return None,
        })
    }

    /// The type behind aliases.
    fn real(p: &Program, ty: &Ty, file: u32) -> Ty {
        let mut ty = ty.clone();
        for _ in 0..6 {
            ty = ty
                .inside(&["unique_ptr", "shared_ptr", "optional", "reference_wrapper"])
                .clone();
            let next = p
                .decl(&ty.name, file)
                .filter(|d| d.kind == Kind::Alias)
                .and_then(|d| d.tuple.first().cloned());
            match next {
                Some(next) if next != ty => ty = next,
                _ => break,
            }
        }
        ty
    }

    /// A router made with these arguments.
    fn build(&self, it: &mut Interp<'_>, ty: &Ty, args: &[V], file: u32) -> Option<V> {
        let ty = Self::real(it.p, ty, file);
        if ty.is(&["Resource", "Settings"]) && it.p.uses(file, &["restbed"]) {
            let paths = V::list(vec![V::str("/")]);
            return Some(it.rec_at("restbed", (file, 0), vec![("paths", paths)]));
        }
        let fw = Self::router(it.p, &ty, file)?;
        if fw == "drogon" {
            return Some(V::Node(self.one(it, fw)));
        }
        let v = it.node(fw);
        let node = &mut it.nodes[v.node()?];
        match (fw, ty.name.as_str()) {
            ("crow", "Blueprint") => match args.first() {
                Some(V::Str(at)) => node.at = Ok(format!("/{}", at.trim_matches('/'))),
                Some(_) => node.at = Err("the prefix of the blueprint".to_owned()),
                None => {}
            },
            ("crow", _) => {
                // Middleware of the application runs for every route unless it
                // says that it has to be asked for.
                for m in &ty.args {
                    let local = it.p.is_a(&m.name, &["ILocalMiddleware"]);
                    if !local {
                        node.guards.push(Guard {
                            name: Rc::from(m.name.as_str()),
                            v: V::Name(Rc::from(m.name.as_str())),
                        });
                    }
                }
            }
            ("cpprestsdk", _) => {
                if let Some(at) = args.first() {
                    node.at = address(at);
                }
            }
            _ => {}
        }
        Some(v)
    }

    fn placed(&self, v: &V, file: u32, line: u32) {
        if let V::Node(n) = v {
            self.places.borrow_mut().insert(*n, (file, line));
        }
    }

    /// The start of a Crow route: what follows adds methods and the handler.
    fn crow(it: &Interp<'_>, node: &V, path: Path, c: &Call<'_>) -> V {
        let path = match path {
            Ok(p) => V::str(&p),
            Err(e) => V::Name(Rc::from(e.as_str())),
        };
        it.rec("crow", c, vec![("node", node.clone()), ("path", path)])
    }

    fn crow_add(it: &mut Interp<'_>, r: &Rc<Rec>, handler: V, extra: V) {
        let Some(node) = r.get("node").node() else {
            return;
        };
        if !r.get("done").is_nil() {
            return;
        }
        r.set("done", V::Bool(true));
        let methods: Vec<String> = r
            .get("methods")
            .items()
            .iter()
            .filter_map(V::text)
            .collect();
        let methods = if methods.is_empty() {
            vec!["GET".to_owned()]
        } else {
            methods
        };
        let new = New {
            guards: kept(r, "guards"),
            extra,
            ..New::of(methods, kept_path(r), handler)
        };
        add(it, node, new, r.file, r.line);
    }

    fn static_files(it: &mut Interp<'_>, node: usize, at: &Path, c: &Call<'_>) {
        let path = at.clone().map(|p| format!("{}/*", p.trim_end_matches('/')));
        let mut new = New::of(vec!["GET".to_owned()], path, V::Nil);
        new.extra = V::str("Files");
        add(it, node, new, c.file(), c.line);
    }

    fn httplib(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> bool {
        match name {
            "Get" | "Post" | "Put" | "Patch" | "Delete" | "Options" | "CustomRoute" => {
                let custom = name == "CustomRoute";
                let method = if custom {
                    c.arg(0).text()
                } else {
                    Some(name.to_uppercase())
                };
                let path = c.path(usize::from(custom));
                let methods = method.into_iter().collect();
                if let Some(pattern) = path.as_ref().ok().filter(|p| is_pattern(p)) {
                    if !is_plain(pattern) {
                        by_pattern(it, methods, pattern, &c.last(), c);
                        return true;
                    }
                    let path = regex_path(Ok(pattern.clone()));
                    add(it, node, New::of(methods, path, c.last()), c.file(), c.line);
                    return true;
                }
                add(it, node, New::of(methods, path, c.last()), c.file(), c.line);
            }
            "WebSocket" => {
                let mut new = New::of(vec!["GET".to_owned()], c.path(0), c.last());
                new.extra = V::str("socket");
                add(it, node, new, c.file(), c.line);
            }
            "set_mount_point" => Self::static_files(it, node, &c.path(0), c),
            "set_pre_routing_handler" | "set_pre_request_handler" => {
                let guards = it.guards(c, 0);
                it.nodes[node].guards.extend(guards);
            }
            _ => return false,
        }
        true
    }

    fn restinio(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> bool {
        let (methods, at) = match name {
            "add_handler" => {
                let which = c.xs.first().map(|a| methods_in(&a.v)).unwrap_or_default();
                let text = c.xs.first().and_then(|a| match &a.v.e {
                    E::Call(f, _) => f.path(),
                    _ => a.v.path(),
                });
                // It only answers that a method is not allowed.
                if text.is_some_and(|t| t.ends_with("none_of_methods")) {
                    return true;
                }
                (which, 1)
            }
            _ => match name.strip_prefix("http_").and_then(method_name) {
                Some(m) => (vec![m], 0),
                None => return false,
            },
        };
        let (path, extra) = match c.arg(at) {
            V::Rec(r) if r.tag == "easy" => (kept_path(&r), V::Rec(Rc::clone(&r))),
            _ => (regex_path(c.path(at)), V::Nil),
        };
        let new = New {
            extra,
            ..New::of(methods, path, c.last())
        };
        add(it, node, new, c.file(), c.line);
        true
    }

    fn drogon(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> bool {
        let (handler, socket) = match name {
            "registerHandler" => (c.arg(1), false),
            "registerHandlerViaRegex" => (c.arg(1), false),
            "registerHttpSimpleController" | "registerWebSocketController" => {
                let class = c.arg(1).text().unwrap_or_default();
                let class = class.rsplit("::").next().unwrap_or("").to_owned();
                let socket = name == "registerWebSocketController";
                let method = if socket {
                    "handleNewMessage"
                } else {
                    "asyncHandleHttpRequest"
                };
                let f = it.p.method(&class, method).cloned();
                (f.map_or(V::Nil, |f| it.fun(&f)), socket)
            }
            "registerPreHandlingAdvice" | "registerPreRoutingAdvice" => {
                let guards = it.guards(c, 0);
                it.nodes[node].guards.extend(guards);
                return true;
            }
            _ => return false,
        };
        let limits = c.xs.get(2).map(|a| &a.v);
        let mut methods = limits.map(methods_in).unwrap_or_default();
        if socket && methods.is_empty() {
            methods.push("GET".to_owned());
        }
        let mut path = c.path(0);
        if name == "registerHandlerViaRegex" {
            let pattern = c.path(0).unwrap_or_else(|e| e);
            if !is_plain(&pattern) {
                by_pattern(it, methods, &pattern, &handler, c);
                return true;
            }
            path = regex_path(Ok(pattern));
        }
        let mut new = New::of(methods, path, handler);
        if let Some(limits) = limits {
            new.guards = filters(limits);
        }
        if socket {
            new.extra = V::str("socket");
        }
        add(it, node, new, c.file(), c.line);
        true
    }

    fn pistache(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        let on = V::Node(node);
        match name {
            // Of a description: `desc.path("/v1")`, `desc.route(desc.get("/x"))`.
            "path" => return Some(it.child(node, c.path(0), Vec::new(), c)),
            "basePath" => it.nodes[node].at = c.path(0),
            "initFromDescription" => {
                if let Some(child) = c.arg(0).node() {
                    it.mount(node, Ok(String::new()), child, Vec::new(), c);
                }
            }
            "route" => {
                let V::Rec(r) = c.arg(0) else { return Some(on) };
                let summary = c.arg(1);
                r.set("node", on);
                r.set("summary", summary);
                return Some(V::Rec(r));
            }
            "addRoute" => {
                let methods = c.xs.first().map(|a| methods_in(&a.v)).unwrap_or_default();
                let new = New::of(methods, c.path(1), c.arg(2));
                add(it, node, new, c.file(), c.line);
            }
            _ => {
                let method = method_name(name)?;
                if c.args.len() > 1 {
                    let new = New::of(vec![method], c.path(0), c.arg(1));
                    add(it, node, new, c.file(), c.line);
                    return Some(on);
                }
                let path = match c.path(0) {
                    Ok(p) => V::str(&p),
                    Err(e) => V::Name(Rc::from(e.as_str())),
                };
                let method = V::list(vec![V::str(&method)]);
                return Some(it.rec("described", c, vec![("path", path), ("methods", method)]));
            }
        }
        Some(on)
    }

    /// `service.publish(resource)` of Restbed.
    fn restbed(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) {
        let V::Rec(r) = c.arg(0) else { return };
        match name {
            "publish" => {
                for path in r.get("paths").items() {
                    let path = path.text().ok_or_else(|| "set_path".to_owned());
                    for one in r.get("handlers").items() {
                        let methods = one.at("method").text().into_iter().collect();
                        let new = New::of(methods, path.clone(), one.at("handler"));
                        add(it, node, new, c.file(), c.line);
                    }
                }
            }
            "start" => {
                if let Some(root) = r.get("root").text() {
                    it.nodes[node].at = Ok(root);
                }
            }
            _ => {}
        }
    }

    /// What is set on a resource or on the settings of Restbed.
    fn restbed_part(r: &Rc<Rec>, name: &str, c: &Call<'_>) {
        match name {
            "set_path" | "set_paths" => r.set("paths", V::list(c.arg(0).items())),
            "set_root" => r.set("root", c.arg(0)),
            "set_method_handler" => {
                let one = vec![(V::str("method"), c.arg(0)), (V::str("handler"), c.last())];
                r.push("handlers", V::Map(Rc::new(one)));
            }
            _ => {}
        }
    }

    /// A Pistache route that is described call by call.
    fn described(it: &mut Interp<'_>, r: &Rc<Rec>, name: &str, c: &Call<'_>) {
        match name {
            "bind" => {
                let Some(node) = r.get("node").node() else {
                    return;
                };
                let methods = r
                    .get("methods")
                    .items()
                    .iter()
                    .filter_map(V::text)
                    .collect();
                let new = New {
                    extra: V::Rec(Rc::clone(r)),
                    ..New::of(methods, kept_path(r), c.arg(0))
                };
                add(it, node, new, r.file, r.line);
            }
            "response" => {
                let status =
                    c.xs.first()
                        .and_then(|a| crate::langs::tokens::out::status_code(&a.v.path()?));
                if let Some(status) = status {
                    r.push("responses", V::list(vec![V::Num(status), c.arg(1)]));
                }
            }
            "parameter" => {
                let ty = c.gens.first().map(|t| t.name.clone()).unwrap_or_default();
                r.push("parameters", V::list(vec![c.arg(0), V::str(&ty), c.arg(1)]));
            }
            _ => {}
        }
    }

    fn lithium(it: &mut Interp<'_>, node: usize, name: &str, c: &Call<'_>) -> Option<V> {
        if name == "add_subapi" {
            let at = c.path(0);
            match c.arg(1) {
                V::Node(child) => it.mount(node, at, child, Vec::new(), c),
                V::Rec(r) if r.tag == "files" => Self::static_files(it, node, &at, c),
                V::Rec(r) if r.tag == "crud" => {
                    for one in ["find_by_id", "create", "update", "remove"] {
                        let path = at
                            .clone()
                            .map(|p| format!("{}/{one}", p.trim_end_matches('/')));
                        let mut new = New::of(vec!["POST".to_owned()], path, V::Nil);
                        new.extra = V::str(&format!("crud.{one}"));
                        add(it, node, new, c.file(), c.line);
                    }
                }
                V::Rec(r) if r.tag == "login" => {
                    for (method, one) in [("POST", "login"), ("GET", "logout"), ("GET", "signup")] {
                        let path = at
                            .clone()
                            .map(|p| format!("{}/{one}", p.trim_end_matches('/')));
                        let mut new = New::of(vec![method.to_owned()], path, V::Nil);
                        new.extra = V::str(&format!("session.{one}"));
                        add(it, node, new, c.file(), c.line);
                    }
                }
                _ => {
                    let text = c.path_of(1, &V::Nil).unwrap_or_else(|e| e);
                    it.look(
                        c.file(),
                        c.line,
                        format!("add_subapi {text}"),
                        "The routes of this part of the API were not found.",
                    );
                }
            }
            return Some(V::Node(node));
        }
        let methods = match name {
            "" => {
                if c.args.len() > 1 {
                    methods_in(&c.xs[0].v)
                } else {
                    Vec::new()
                }
            }
            _ => vec![method_name(name)?],
        };
        let path = match c.path(c.args.len().saturating_sub(1)) {
            Ok(p) => V::str(&p),
            Err(e) => V::Name(Rc::from(e.as_str())),
        };
        let methods = V::list(methods.iter().map(|m| V::str(m)).collect());
        Some(it.rec(
            "li",
            c,
            vec![
                ("node", V::Node(node)),
                ("path", path),
                ("methods", methods),
            ],
        ))
    }

    /// The endpoints of an oat++ controller.
    pub(super) fn controller(&self, it: &mut Interp<'_>, node: usize, class: &V) {
        let V::Obj(obj) = class else { return };
        if !self.added.borrow_mut().insert(Rc::clone(&obj.ty)) {
            return;
        }
        let at = match obj.f.borrow().get("\0prefix") {
            Some(V::Str(s)) => Ok(s.to_string()),
            Some(V::Null) | None => Ok(String::new()),
            Some(_) => Err("the prefix of the controller".to_owned()),
        };
        let p = it.p;
        let all: Vec<_> = p.methods(&obj.ty).cloned().collect();
        for f in all {
            let Some(a) = f.attr(&["ENDPOINT", "ENDPOINT_ASYNC"]) else {
                continue;
            };
            let parts = crate::langs::tokens::lex::split(&a.args, ",");
            let text = |i: usize| parts.get(i).and_then(|t| super::text_tokens(p, f.file, t));
            let method = text(0).map(|m| m.to_uppercase());
            let path = match (&at, text(1)) {
                (Ok(at), Some(path)) => Ok(crate::langs::tokens::eval::join(at, &path)),
                (Err(e), _) => Err(e.clone()),
                (_, None) => Err(parts
                    .get(1)
                    .map(|t| crate::langs::tokens::lex::show(t))
                    .unwrap_or_default()),
            };
            let mut handler = Rc::clone(&f);
            if a.last() == "ENDPOINT_ASYNC" {
                if let Some(act) = p.method(&f.name, "act") {
                    handler = Rc::clone(act);
                }
            }
            let new = New {
                extra: V::str(&f.name),
                ..New::of(method.into_iter().collect(), path, it.fun(&handler))
            };
            add(it, node, new, f.file, a.line);
        }
        self.preflights(it, node, &obj.ty);
    }

    /// `router->route("GET", "/x", std::make_shared<Handler>())` of oat++.
    fn plain(it: &mut Interp<'_>, node: usize, c: &Call<'_>) {
        let handler = match c.arg(2) {
            V::Obj(o) => it.p.method(&o.ty, "handle").cloned(),
            _ => None,
        };
        let handler = handler.map_or(V::Nil, |f| it.fun(&f));
        let methods = c.arg(0).text().map(|m| m.to_uppercase());
        let new = New::of(methods.into_iter().collect(), c.path(1), handler);
        add(it, node, new, c.file(), c.line);
    }

    /// `ADD_CORS(show)` adds a route for OPTIONS next to that of the endpoint.
    fn preflights(&self, it: &mut Interp<'_>, node: usize, class: &str) {
        let p = it.p;
        let Some(d) = p.decl(class, 0).cloned() else {
            return;
        };
        for (i, args) in macros(&d.src, &["ADD_CORS"]) {
            let name = args.first().and_then(Tok::id).unwrap_or("");
            let of = it.nodes[node]
                .items
                .iter()
                .rev()
                .find_map(|item| match item {
                    Item::Route(r) if r.extra.as_str() == Some(name) && r.file == d.file => {
                        Some(r.path.clone())
                    }
                    _ => None,
                });
            if let Some(path) = of {
                let mut new = New::of(vec!["OPTIONS".to_owned()], path, V::Nil);
                new.extra = V::str("preflight");
                add(it, node, new, d.file, d.src[i].line);
            }
        }
    }
}

/// The path kept in a half-built route.
fn kept_path(r: &Rec) -> Path {
    match r.get("path") {
        V::Str(s) => Ok(s.to_string()),
        V::Name(e) => Err(e.to_string()),
        _ => Err(String::new()),
    }
}

fn address(v: &V) -> Path {
    match v {
        V::Str(s) => Ok(path_of_address(s)),
        _ => Err("the address of the listener".to_owned()),
    }
}

/// Whether a path of cpp-httplib is a regular expression: it is one unless it
/// has parameters such as `:id` or no special sign at all.
fn is_pattern(path: &str) -> bool {
    !path.contains("/:") && path.contains(['(', '[', '*', '+', '\\', '|', '?', '^', '$'])
}

/// Whether every group of a regular expression stays in one part of the path, or
/// is all of its rest, and everything else is plain text: `/items/([^/]+)/text`.
pub(super) fn is_plain(pattern: &str) -> bool {
    let mut rest = pattern.trim_start_matches('^').trim_end_matches('$');
    let mut before = '/';
    while let Some(c) = rest.chars().next() {
        if c != '(' {
            if !(c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~')) {
                return false;
            }
            before = c;
            rest = &rest[1..];
            continue;
        }
        let Some((group, after)) = rest[1..].split_once(')') else {
            return false;
        };
        let one = group.strip_suffix(['+', '*']).unwrap_or(group);
        let class = one.len() > 2
            && one.starts_with('[')
            && one.ends_with(']')
            && !one[1..one.len() - 1].contains([']', '(']);
        let known = one != group && (class || matches!(one, "." | "\\d" | "\\w"));
        // What is next to a group has to tell where it ends.
        let ends = !after.starts_with('(') && before != ')';
        if !known || !ends || (one == "." && !(before == '/' && after.is_empty())) {
            return false;
        }
        rest = after;
        before = ')';
    }
    true
}

/// A route for every address that fits a regular expression.
fn by_pattern(it: &mut Interp<'_>, methods: Vec<String>, pattern: &str, handler: &V, c: &Call<'_>) {
    let which = if methods.is_empty() {
        "ANY".to_owned()
    } else {
        methods.join("|")
    };
    let name = handler.fun().map(|f| f.title()).filter(|t| !t.is_empty());
    let by = name.map_or(String::new(), |n| format!(" ({n})"));
    it.look(c.file(), c.line, format!("{which} {pattern}{by}"), PATTERN);
}

pub(super) const PATTERN: &str =
    "The path is a regular expression, which stands for many addresses.";

/// A path written as a regular expression, with a name for each group.
pub(super) fn regex_path(path: Path) -> Path {
    let path = path?;
    let path = path.trim_start_matches('^').trim_end_matches('$');
    let mut out = String::new();
    let mut n = 0;
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let named = out.ends_with(|c: char| c.is_alphanumeric() || c == '_') && {
            let tail = out.rsplit('/').next().unwrap_or("");
            tail.starts_with(':')
        };
        match c {
            '(' if !named => {
                let mut depth = 0;
                let from = i;
                while i < chars.len() {
                    match chars[i] {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    i += 1;
                }
                let inner: String = chars[from + 1..i.min(chars.len())].iter().collect();
                n += 1;
                out.push_str(&format!("{{param{n}:{inner}}}"));
            }
            '(' => {
                // The pattern of a named parameter stays with it.
                let mut depth = 0;
                while i < chars.len() {
                    out.push(chars[i]);
                    match chars[i] {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    i += 1;
                }
            }
            '.' if chars.get(i + 1) == Some(&'*') => {
                out.push('*');
                i += 1;
            }
            '\\' => {}
            _ => out.push(c),
        }
        i += 1;
    }
    Ok(out)
}

/// The filters between the methods of a Drogon route.
pub(super) fn filters(limits: &X) -> Vec<Guard> {
    let mut out = Vec::new();
    walk(limits, &mut |x| {
        if let E::Str(s) = &x.e {
            let name: Rc<str> = Rc::from(s.rsplit("::").next().unwrap_or(s));
            out.push(Guard {
                v: V::Name(Rc::clone(&name)),
                name,
            });
        }
    });
    out
}

/// The path an easy-parser route is put together from.
fn easy_path(c: &Call<'_>) -> (String, Vec<V>) {
    let mut path = String::new();
    let mut types = Vec::new();
    for (a, (_, v)) in c.xs.iter().zip(&c.args) {
        if let V::Str(s) = v {
            path.push_str(s);
            continue;
        }
        types.push(V::Name(easy_type(&a.v, c)));
        path.push_str(&format!("{{param{}}}", types.len()));
    }
    (path, types)
}

fn easy_type(x: &X, c: &Call<'_>) -> Rc<str> {
    let mut found = None;
    walk(x, &mut |x| {
        if let E::Call(f, _) = &x.e {
            if let E::Name(_, gens) | E::Dot(_, _, gens) = &f.e {
                if let (None, Some(ty)) = (&found, gens.first()) {
                    found = Some(ty.show());
                }
            }
        }
    });
    // A parser kept in a variable.
    if let (None, Some(V::Rec(r))) = (&found, x.path().and_then(|p| c.env.get(&p))) {
        found = r.get("ty").last().map(str::to_owned);
    }
    Rc::from(found.as_deref().unwrap_or("string"))
}

impl Host for CppHost {
    fn words(&self) -> &[&'static str] {
        &[
            "CROW_ROUTE",
            "CROW_BP_ROUTE",
            "CROW_WEBSOCKET_ROUTE",
            "Blueprint",
            "SimpleApp",
            "crow",
            "register_blueprint",
            "route_dynamic",
            "httplib",
            "SSLServer",
            "set_mount_point",
            "registerHandler",
            "registerHandlerViaRegex",
            "registerHttpSimpleController",
            "registerWebSocketController",
            "addController",
            "ApiController",
            "HttpRouter",
            "Routes",
            "Rest",
            "Description",
            "http_listener",
            "support",
            "express_router_t",
            "easy_parser_router_t",
            "add_handler",
            "http_get",
            "http_post",
            "http_api",
            "add_subapi",
            "restbed",
            "set_method_handler",
        ]
    }

    fn call(&self, it: &mut Interp<'_>, name: &str, c: &Call<'_>) -> Option<V> {
        let parts: Vec<&str> = name.split('.').collect();
        let last = *parts.last()?;
        match last {
            "make_unique" | "make_shared" | "make_optional" => {
                let ty = c.gens.first()?;
                let args: Vec<V> = c.args.iter().map(|(_, v)| v.clone()).collect();
                if let Some(v) = self.build(it, ty, &args, c.file()) {
                    self.placed(&v, c.file(), c.line);
                    return Some(v);
                }
                let d = it.p.decl(&ty.name, c.file())?;
                let (name, file) = (Rc::clone(&d.name), d.file);
                Some(it.construct(&name, c.args.clone(), file))
            }
            "CROW_ROUTE" | "CROW_BP_ROUTE" => {
                let node = c.arg(0);
                Some(Self::crow(it, &node, c.path(1), c))
            }
            "CROW_WEBSOCKET_ROUTE" => {
                let node = c.arg(0);
                let v = Self::crow(it, &node, c.path(1), c);
                if let V::Rec(r) = &v {
                    Self::crow_add(it, r, V::Nil, V::str("socket"));
                }
                Some(v)
            }
            "CROW_CATCHALL_ROUTE" | "OATPP_COMPONENT" => Some(V::Null),
            "app" if parts.contains(&"drogon") || it.p.uses(c.file(), &["drogon"]) => {
                Some(V::Node(self.one(it, "drogon")))
            }
            "for_each" if c.args.len() > 2 => {
                let pairs = match c.arg(0) {
                    V::Map(all) => {
                        let one = |(k, v): &(V, V)| V::list(vec![k.clone(), v.clone()]);
                        all.iter().map(one).collect()
                    }
                    all => all.items(),
                };
                for one in pairs.into_iter().take(200) {
                    it.apply(&c.last(), vec![one]);
                }
                Some(V::Null)
            }
            "string" | "string_view" if c.args.len() == 1 => Some(c.arg(0)),
            "U" | "_XPLATSTR" | "_T" | "uri_builder" | "uri" => Some(c.arg(0)),
            "bind" | "bind_front" | "mem_fn" => Some(c.arg(0)),
            "createShared" if parts.contains(&"HttpRouter") => Some(V::Node(self.one(it, "oat++"))),
            "path_to_params" | "path_to_tuple" => {
                let (path, types) = easy_path(c);
                let fields = vec![
                    ("path", V::str(&path)),
                    ("types", V::list(types)),
                    ("tuple", V::Bool(last == "path_to_tuple")),
                ];
                Some(it.rec("easy", c, fields))
            }
            "ApiController" => {
                if let Some(V::Obj(obj)) = &c.env.this {
                    let at = if c.args.len() > 1 { c.last() } else { V::Null };
                    obj.f.borrow_mut().insert(Rc::from("\0prefix"), at);
                }
                Some(V::Null)
            }
            "serve_directory" | "serve_file" => Some(it.rec("files", c, Vec::new())),
            "sql_crud_api" => Some(it.rec("crud", c, Vec::new())),
            "http_authentication_api" => Some(it.rec("login", c, Vec::new())),
            _ => {
                // `epr::non_negative_decimal_number_p<T>()` kept for later.
                if last.ends_with("_number_p") {
                    let ty = V::Name(Rc::from(c.gens.first()?.show().as_str()));
                    return Some(it.rec("parser", c, vec![("ty", ty)]));
                }
                if parts.contains(&"Routes") {
                    // `Routes::Remove(router, Http::Method::Get, "/x")` takes a route away.
                    let gone = c.xs.get(1).map(|a| methods_in(&a.v)).unwrap_or_default();
                    if let ("Remove", V::Node(n), [method]) = (last, c.arg(0), &gone[..]) {
                        let path = c.path(2);
                        it.nodes[n].items.retain(|item| match item {
                            Item::Route(r) => r.path != path || !r.methods.contains(method),
                            Item::Mount { .. } => true,
                        });
                        return Some(V::Null);
                    }
                    let method =
                        method_name(last).or((last == "Remove").then(|| "DELETE".to_owned()))?;
                    let node = match c.arg(0) {
                        V::Node(n) => n,
                        _ => self.one(it, "pistache"),
                    };
                    let new = New::of(vec![method], c.path(1), c.arg(2));
                    add(it, node, new, c.file(), c.line);
                    return Some(V::Null);
                }
                let ty = Ty {
                    path: name.to_owned(),
                    ..Ty::new(last, c.gens.to_vec())
                };
                let args: Vec<V> = c.args.iter().map(|(_, v)| v.clone()).collect();
                let v = self.build(it, &ty, &args, c.file())?;
                self.placed(&v, c.file(), c.line);
                Some(v)
            }
        }
    }

    fn method(&self, it: &mut Interp<'_>, on: &V, name: &str, c: &Call<'_>) -> Option<V> {
        if let (V::Str(at), "append_path") = (on, name) {
            let more = c.arg(0).text()?;
            return Some(V::str(&join(at, &more)));
        }
        if let V::Str(at) = on {
            match name {
                "to_uri" => return Some(on.clone()),
                "path" if c.args.is_empty() && at.contains("://") => {
                    return Some(V::str(&path_of_address(at)));
                }
                _ => {}
            }
        }
        if let V::Rec(r) = on.clone() {
            if r.tag == "address" {
                let at = r.get("path").text();
                match name {
                    "set_path" => r.set("path", V::str(&path_of_address(&c.arg(0).text()?))),
                    "append_path" => {
                        r.set(
                            "path",
                            V::str(&join(&at.unwrap_or_default(), &c.arg(0).text()?)),
                        );
                    }
                    "to_uri" | "to_string" | "path" => {
                        return Some(at.map_or(V::Nil, |at| V::str(&at)));
                    }
                    _ => {}
                }
                return Some(on.clone());
            }
        }
        // `std::for_each(all.begin(), all.end(), ..)`
        if matches!(on, V::List(_) | V::Map(_))
            && matches!(name, "begin" | "end" | "cbegin" | "cend")
        {
            return Some(on.clone());
        }
        if name == "addController" {
            let node = on.node().unwrap_or_else(|| self.one(it, "oat++"));
            self.controller(it, node, &c.arg(0));
            return Some(on.clone());
        }
        // The router may come out of a component that was not followed.
        let oat = name == "route" && c.args.len() > 2 && it.p.uses(c.file(), &["oatpp"]);
        if oat && matches!(on, V::Nil | V::Null | V::Name(_)) {
            let node = self.one(it, "oat++");
            Self::plain(it, node, c);
            return Some(on.clone());
        }
        if let V::Rec(r) = on {
            match r.tag {
                "crow" => match name {
                    "methods" => {
                        let all = c.xs.iter().flat_map(|a| methods_in(&a.v));
                        let all = all.map(|m| V::str(&m)).collect();
                        r.set("methods", V::list(all));
                    }
                    "CROW_MIDDLEWARES" => {
                        for a in c.xs.iter().skip(1) {
                            let name = a.v.path().unwrap_or_default();
                            let name: Rc<str> = Rc::from(name.rsplit('.').next().unwrap_or(""));
                            let g = Guard {
                                v: V::Name(Rc::clone(&name)),
                                name,
                            };
                            r.push("guards", packed(&g));
                        }
                    }
                    "websocket" | "onopen" | "onmessage" | "onclose" | "onaccept" => {
                        Self::crow_add(it, r, V::Nil, V::str("socket"));
                    }
                    _ => {}
                },
                "described" => Self::described(it, r, name, c),
                "restbed" => Self::restbed_part(r, name, c),
                _ => {}
            }
            return Some(on.clone());
        }
        let node = on.node()?;
        match it.fw(node) {
            "crow" => match name {
                "register_blueprint" => {
                    let child = c.arg(0).node()?;
                    it.mount(node, Ok(String::new()), child, Vec::new(), c);
                }
                "route_dynamic" | "route" => return Some(Self::crow(it, on, c.path(0), c)),
                "CROW_MIDDLEWARES" => {
                    for a in c.xs.iter().skip(1) {
                        let name: Rc<str> = Rc::from(a.v.path().unwrap_or_default().as_str());
                        it.nodes[node].guards.push(Guard {
                            v: V::Name(Rc::clone(&name)),
                            name,
                        });
                    }
                }
                _ => {}
            },
            "cpp-httplib" => {
                Self::httplib(it, node, name, c);
            }
            "restinio" => {
                Self::restinio(it, node, name, c);
            }
            "drogon" => {
                Self::drogon(it, node, name, c);
            }
            "oat++" if name == "route" && c.args.len() > 2 => Self::plain(it, node, c),
            "cpprestsdk" if name == "support" => {
                let methods = if c.args.len() > 1 {
                    methods_in(&c.xs[0].v)
                } else {
                    Vec::new()
                };
                let new = New::of(methods, Ok(String::new()), c.last());
                // What nobody knows is the address, so that is the place to look at.
                let place = self.places.borrow().get(&node).copied();
                let known = it.nodes[node].at.is_ok();
                let (file, line) = place.filter(|_| !known).unwrap_or((c.file(), c.line));
                add(it, node, new, file, line);
            }
            "restbed" => Self::restbed(it, node, name, c),
            "pistache" => return Self::pistache(it, node, name, c),
            "lithium" => return Self::lithium(it, node, name, c).or(Some(on.clone())),
            _ => {}
        }
        Some(on.clone())
    }

    fn applied(&self, it: &mut Interp<'_>, on: &V, c: &Call<'_>) -> Option<V> {
        match on {
            V::Rec(r) if r.tag == "crow" => {
                Self::crow_add(it, r, c.arg(0), V::Nil);
                Some(V::Null)
            }
            V::Node(n) if it.fw(*n) == "lithium" => Self::lithium(it, *n, "", c),
            _ => None,
        }
    }

    fn assign(&self, it: &mut Interp<'_>, on: &V, name: &str, v: &V) -> bool {
        match on {
            V::Rec(r) if r.tag == "li" && name.is_empty() => {
                if let Some(node) = r.get("node").node() {
                    let methods = r
                        .get("methods")
                        .items()
                        .iter()
                        .filter_map(V::text)
                        .collect();
                    let new = New::of(methods, kept_path(r), v.clone());
                    add(it, node, new, r.file, r.line);
                }
                true
            }
            V::Node(n) if name.is_empty() && it.fw(*n) == "cpprestsdk" => {
                it.nodes[*n].at = address(v);
                true
            }
            V::Node(_) => true,
            _ => false,
        }
    }

    fn make(
        &self,
        it: &mut Interp<'_>,
        ty: &Ty,
        fields: &V,
        env: &crate::langs::tokens::value::Env,
        line: u32,
    ) -> Option<V> {
        // `http_listener listener{url};`
        let v = self.build(it, ty, &fields.items(), env.file)?;
        self.placed(&v, env.file, line);
        Some(v)
    }

    fn of_type(&self, it: &mut Interp<'_>, ty: &Ty, file: u32) -> Option<V> {
        if ty.name == "uri_builder" {
            // An address that is put together part by part.
            return Some(it.rec_at("address", (file, 0), vec![("path", V::str("/"))]));
        }
        let of = ty.args.first().map(|t| Self::real(it.p, t, file));
        // Routers that are collected first.
        if ty.is(&["vector", "list", "deque"])
            && of.is_some_and(|t| Self::router(it.p, &t, file).is_some())
        {
            return Some(V::list(Vec::new()));
        }
        self.build(it, ty, &[], file)
    }
}

/// The arguments of a call without labels, for helpers that take expressions.
pub(super) fn values(args: &[Arg]) -> Vec<X> {
    args.iter().map(|a| Rc::clone(&a.v)).collect()
}
