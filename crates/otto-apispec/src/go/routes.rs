//! Finds route registrations by evaluating the functions that make them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use super::ctx::{file_mime, BodyUse, ParamUse, ReplyBody, ReplyUse, Style, ANY_FILE};
use super::eval::{Env, Interp};
use super::stdlib;
use super::types::{named, no_binds, Ty};
use super::value::{FnVal, RouterVal, Val, K};
use super::{entries, restful};
use super::{FnDecl, GoRepo, SrcFile};
use crate::ast::Nd;
use crate::langs::lines::FoundRoute;
use crate::model::Auth;
use crate::text::{detect_auth_hint_from_text, looks_like_route_path, to_openapi_path};
use crate::text::{merge_auth_hints, path_shape};

/// Most registrations kept for one repository.
const MAX_REGISTRATIONS: usize = 20_000;

/// A Go file handed to [`find_go_routes`]. Without text it is read on demand.
pub struct GoSource {
    /// Path relative to the repository root.
    pub rel: String,
    pub text: Option<String>,
}

/// A registration that was seen but not resolved.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct GoFinding {
    pub file: String,
    pub line: u32,
    pub text: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct GoRoutes {
    pub routes: Vec<FoundRoute>,
    pub unresolved: Vec<GoFinding>,
    /// A limit was reached, so something may be missing.
    pub truncated: bool,
}

/// What the registration itself says about an operation, as Huma, go-restful
/// and go-zero do.
#[derive(Clone, Default)]
pub(crate) struct Stated {
    pub summary: Option<String>,
    pub description: Option<String>,
    pub operation_id: Option<String>,
    pub tags: Vec<String>,
    pub deprecated: bool,
    pub params: Vec<ParamUse>,
    pub bodies: Vec<BodyUse>,
    pub replies: Vec<ReplyUse>,
    pub auth: Option<Auth>,
    /// The handler does not have to be read as well.
    pub complete: bool,
    pub notes: Vec<String>,
    /// Media types a go-restful route takes and gives.
    pub consumes: Vec<String>,
    pub produces: Vec<String>,
    /// What the handler returns is the answer, as in Iris controllers.
    pub action: bool,
    /// Huma adds the address of its schema to every object it reads or writes.
    pub links: bool,
    /// The handler compares the address itself.
    pub own_path: bool,
    /// Only a comment above the handler says so.
    pub comment: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Route,
    Use,
    /// Only checks requests to a path before the route itself runs.
    Filter,
    /// A route that is still being described, as Gorilla mux does.
    Draft,
    Dropped,
}

#[derive(Clone)]
pub(crate) struct Reg {
    pub kind: Kind,
    /// Empty for every method.
    pub methods: Vec<String>,
    pub path: String,
    pub router: RouterVal,
    /// Middleware first, the handler last.
    pub handlers: Vec<(Val, String)>,
    pub file: String,
    pub line: u32,
    /// Set when a dependency registers the route.
    pub library: Option<String>,
    pub text: String,
    pub stated: Stated,
}

pub(crate) struct Mount {
    pub child: u32,
    pub router: RouterVal,
    pub path: String,
    /// The child sees the whole path, not only what follows the mount point.
    pub whole_path: bool,
    pub before: Vec<(Val, String)>,
    pub seq: usize,
}

#[derive(Default)]
pub(crate) struct App {
    pub error_handler: Option<Val>,
    /// Path of a go-restful web service, which is set after it is made.
    pub root: String,
    /// That path is made while the service runs.
    pub unknown_root: bool,
    /// Media types that service takes and gives.
    pub consumes: Vec<String>,
    pub produces: Vec<String>,
    /// Login schemes a Huma configuration names.
    pub schemes: Vec<(String, crate::model::Scheme)>,
    /// What that configuration asks of every operation.
    pub security: Option<Val>,
    /// It has no link to the schema in its objects.
    pub unlinked: bool,
    /// Functions a Huma group changes its operations with, by its scope.
    pub modifiers: Vec<(u32, Val)>,
}

#[derive(Default)]
pub(crate) struct RouteLog {
    pub regs: Vec<Reg>,
    pub apps: Vec<App>,
    pub mounts: Vec<Mount>,
    /// What is put around a whole application when it is served.
    pub outer: Vec<(u32, Vec<(Val, String)>)>,
    pub needs: Vec<GoFinding>,
    /// Functions that surely do, or call one that does.
    pub leads: HashSet<(usize, u32)>,
    /// The same as `called_keys` names them.
    lead_keys: HashSet<String>,
    pub visited: HashSet<(usize, u32)>,
    /// Registration calls that were evaluated.
    pub(super) seen: HashSet<(usize, u32)>,
    registers: HashMap<(usize, u32), bool>,
    /// Closures that register routes and were not called yet.
    pub pending: Vec<Rc<FnVal>>,
    /// Those that `init` made, for later.
    pub kept: Vec<Rc<FnVal>>,
    /// Routers of the current entry whose creation is not visible.
    implied: BTreeMap<&'static str, Rc<RouterVal>>,
    /// Routers a package keeps for its package-level functions.
    defaults: BTreeMap<&'static str, Rc<RouterVal>>,
    scopes: u32,
    pub truncated: bool,
}

/// A route with everything that runs before it.
pub(crate) struct Route {
    pub methods: Vec<String>,
    pub path: String,
    pub host: Option<String>,
    pub before: Vec<(Val, String)>,
    pub handler: Option<(Val, String)>,
    pub app: u32,
    pub reg: usize,
}

/// Path and host of a route, and what runs before it.
type Placed = (String, Option<String>, Vec<(Val, String)>);

const HTTP_METHODS: &[&str] = &[
    "GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "CONNECT", "TRACE",
];

/// The HTTP method a registration function is named after.
pub(crate) fn verb(name: &str) -> Option<&'static str> {
    HTTP_METHODS
        .iter()
        .find(|m| {
            **m == name
                || (name.len() == m.len()
                    && name.eq_ignore_ascii_case(m)
                    && name.starts_with(char::is_uppercase))
        })
        .copied()
}

/// Names of functions and methods that register routes in some framework.
pub(super) fn is_register_name(name: &str) -> bool {
    // Hertz has a second name for each, which also takes the handler's name.
    let name = name.strip_suffix("EX").unwrap_or(name);
    verb(name).is_some()
        || matches!(
            name,
            "Any"
                | "All"
                | "Add"
                | "Handle"
                | "HandleFunc"
                | "Handler"
                | "HandlerFunc"
                | "Method"
                | "MethodFunc"
                | "Match"
                | "HandleMany"
                | "Group"
                | "Route"
                | "Party"
                | "PartyFunc"
                | "Mount"
                | "With"
                | "Use"
                | "Static"
                | "StaticFS"
                | "StaticFile"
                | "File"
                | "ServeFiles"
                | "HandleDir"
                | "PathPrefix"
                | "Path"
                | "Subrouter"
                | "Router"
                | "RESTRouter"
                | "AutoRouter"
                | "AutoPrefix"
                | "Include"
                | "AddNamespace"
                | "NewNamespace"
                | "CtrlGet"
                | "CtrlPost"
                | "CtrlPut"
                | "CtrlDelete"
                | "CtrlPatch"
                | "CtrlAny"
                | "Register"
                | "AddRoutes"
                | "AddRoute"
                | "AutoRegister"
                | "Methods"
                | "NewGroup"
                | "RouteChain"
                | "HandlePrefix"
        )
}

impl RouteLog {
    fn scope(&mut self) -> u32 {
        self.scopes += 1;
        self.scopes
    }

    pub fn new_router(&mut self, framework: &'static str) -> RouterVal {
        self.apps.push(App::default());
        let scope = self.scope();
        RouterVal {
            prefix: String::new(),
            app: (self.apps.len() - 1) as u32,
            framework,
            host: None,
            strip: None,
            scopes: Rc::new(vec![scope]),
            before: Vec::new(),
            wraps: Vec::new(),
            controller: None,
            notes: Vec::new(),
            methods: Vec::new(),
        }
    }

    /// The router of this entry that only its type tells of.
    pub fn implied_router(&mut self, framework: &'static str) -> Rc<RouterVal> {
        if let Some(router) = self.implied.get(framework) {
            return Rc::clone(router);
        }
        let router = Rc::new(self.new_router(framework));
        self.implied.insert(framework, Rc::clone(&router));
        router
    }

    /// The router behind a package's own functions, such as `http.HandleFunc`.
    pub fn default_router(&mut self, framework: &'static str) -> Rc<RouterVal> {
        if let Some(router) = self.defaults.get(framework) {
            return Rc::clone(router);
        }
        let router = Rc::new(self.new_router(framework));
        self.defaults.insert(framework, Rc::clone(&router));
        router
    }

    /// A router inside another one.
    pub fn inner(&mut self, of: &RouterVal, path: &str, before: Vec<(Val, String)>) -> RouterVal {
        let mut scopes = of.scopes.as_ref().clone();
        scopes.push(self.scope());
        let mut all = of.before.clone();
        all.extend(before);
        // These add text to text, and a missing first slash only at the end.
        let raw = matches!(of.framework, "go-echo" | "go-gorilla-mux");
        RouterVal {
            prefix: if raw {
                format!("{}{path}", of.prefix)
            } else {
                join(of.framework, &of.prefix, path)
            },
            app: of.app,
            framework: of.framework,
            host: of.host.clone(),
            strip: None,
            scopes: Rc::new(scopes),
            before: all,
            wraps: Vec::new(),
            controller: of.controller.clone(),
            notes: of.notes.clone(),
            methods: of.methods.clone(),
        }
    }
}

pub(crate) fn router_val(router: RouterVal) -> Val {
    Val::with(Ty::Unknown, K::Router(Rc::new(router)))
}

/// Put a path behind a prefix the way the framework does.
pub(crate) fn join(framework: &str, prefix: &str, path: &str) -> String {
    match framework {
        // These two add text to text; only a missing first slash is put in.
        "go-echo" | "go-gorilla-mux" => {
            let whole = format!("{prefix}{path}");
            if whole.starts_with('/') {
                whole
            } else {
                format!("/{whole}")
            }
        }
        "go-net-http" if prefix.is_empty() => path.to_owned(),
        _ => {
            let mut out = prefix.trim_end_matches('/').to_owned();
            if path.is_empty() {
                return if out.is_empty() { "/".to_owned() } else { out };
            }
            // Iris and go-restful serve `/x` and `/x/` alike, and Chi serves the
            // root of a sub-router at its mount point. Fiber and Beego serve both as
            // well, but keep the path as it was written.
            let same = matches!(framework, "go-iris" | "go-restful" | "go-chi");
            if path == "/" && same && !out.is_empty() {
                return out;
            }
            if !path.starts_with('/') {
                out.push('/');
            }
            out.push_str(path);
            if same && framework != "go-chi" && out.len() > 1 && out.ends_with('/') {
                out.pop();
            }
            out
        }
    }
}

impl Interp<'_> {
    // ---- where a registration is -------------------------------------------

    /// The place in the repository a registration belongs to, and the library
    /// that makes it when it is not the repository itself.
    pub fn position(&self, path: Option<&Val>, n: &Nd) -> (String, u32, Option<String>) {
        let own = |node: &Nd| !node.f.external;
        if let Some(at) = path.and_then(|p| p.at.as_ref()).filter(|a| own(a)) {
            // The path may be written in the call itself, over several lines.
            if at.f.rel == n.f.rel && at.i > n.i && within(at, n) {
                return (n.f.rel.clone(), n.line(), None);
            }
            let line = statement_start(at).line();
            return (at.f.rel.clone(), line, None);
        }
        if own(n) {
            return (n.f.rel.clone(), n.line(), None);
        }
        let library =
            n.f.rel
                .rsplit_once('/')
                .map_or_else(|| n.f.rel.clone(), |(dir, _)| dir.to_owned());
        match self.sites.iter().rev().find(|s| own(s)) {
            Some(site) => (site.f.rel.clone(), site.line(), Some(library)),
            None => (n.f.rel.clone(), n.line(), Some(library)),
        }
    }

    pub fn need(&mut self, path: Option<&Val>, n: &Nd, reason: &str) {
        let (file, line, _) = self.position(path, n);
        let text = self.own_text(n).chars().take(160).collect();
        self.need_at(file, line, text, reason);
    }

    /// The code of a registration. For one that a library makes it is the call
    /// in the repository that led there: other people's code is not copied.
    pub fn own_text(&self, n: &Nd) -> String {
        if !n.f.external {
            return short(n);
        }
        let site = self.sites.iter().rev().find(|s| !s.f.external);
        site.map(short).unwrap_or_default()
    }

    pub fn need_at(&mut self, file: String, line: u32, text: String, reason: &str) {
        let known = self
            .log
            .needs
            .iter()
            .any(|x| x.file == file && x.line == line);
        if !known && self.log.needs.len() < MAX_REGISTRATIONS {
            self.log.needs.push(GoFinding {
                file,
                line,
                text,
                reason: reason.to_owned(),
            });
        }
    }

    // ---- registering --------------------------------------------------------

    /// Handler arguments with their source text, lists and spreads opened up.
    pub fn handlers(&self, args: &[Val], nodes: &[Nd], from: usize) -> Vec<(Val, String)> {
        let mut out = Vec::new();
        for (i, arg) in args.iter().enumerate().skip(from) {
            // Of a library's code only names are kept.
            let text = nodes.get(i).map_or_else(String::new, |n| match n.kind() {
                _ if !n.f.external => n.text().to_owned(),
                "identifier" | "selector_expression" => n.text().to_owned(),
                "call_expression" => n.field_text("function"),
                _ => String::new(),
            });
            match &arg.k {
                K::Tuple(items) | K::List(items) => {
                    out.extend(items.iter().map(|v| (v.clone(), text.clone())));
                }
                _ => out.push((arg.clone(), text)),
            }
        }
        out
    }

    /// Record one registration for each path the value can have.
    pub fn register(
        &mut self,
        router: &RouterVal,
        methods: Option<Vec<String>>,
        path: &Val,
        handlers: Vec<(Val, String)>,
        stated: Stated,
        n: &Nd,
    ) -> Option<usize> {
        let Some(methods) = methods else {
            self.need(
                Some(path),
                n,
                "The HTTP method of this route is chosen while the service runs.",
            );
            return None;
        };
        let mut stated = stated;
        let options = path.options();
        let known: Vec<&str> = options.iter().filter_map(Val::as_str).collect();
        if known.len() == 1 && options.len() > 1 {
            stated.notes.push(CAN_CHANGE.to_owned());
        }
        if known.len() != 1 {
            let reason = if known.is_empty() {
                "The path of this route is put together while the service runs."
            } else {
                "The path of this route depends on a condition."
            };
            self.need(Some(path), n, reason);
            return None;
        }
        let raw = known[0].to_owned();
        let (method, host, raw) = match router.framework {
            "go-net-http" => split_pattern(&raw),
            // Chi takes `GET /seeds` too, but no host.
            "go-chi" if raw.contains(' ') => {
                let (method, _, raw) = split_pattern(&raw);
                (method, None, raw)
            }
            _ => (None, None, raw),
        };
        let named = host.map(|host| RouterVal {
            host: Some(host),
            ..router.clone()
        });
        let router = named.as_ref().unwrap_or(router);
        let methods = method.map_or(methods, |m| vec![m]);
        let methods = if methods.is_empty() {
            router.methods.clone()
        } else {
            methods
        };
        if !raw.is_empty() && !looks_like_route_path(&raw) {
            self.need(Some(path), n, "This does not look like a path.");
            return None;
        }
        let mut handlers = handlers;
        if let Some(controller) = &router.controller {
            // `b.Handle("GET", "/open", "Open")` names a method of the controller.
            if let Some((last, _)) = handlers.last_mut() {
                let action = last.as_str().map(str::to_owned);
                if let Some(action) = action.and_then(|a| self.method_value(controller, &a)) {
                    *last = action;
                    stated.action = true;
                }
            }
        }
        handlers.retain(|(h, _)| !is_label(h));
        if router.framework == "go-beego" {
            // `/x/?:id` also serves `/x/`.
            if let Some(at) = raw.find("?:") {
                let given = |text: String| Val {
                    at: path.at.clone(),
                    ..Val::str(text)
                };
                let (short, long) = (given(raw[..at].to_owned()), given(raw.replacen('?', "", 1)));
                let again = (Some(methods.clone()), handlers.clone(), stated.clone());
                self.register(router, again.0, &short, again.1, again.2, n);
                return self.register(router, Some(methods), &long, handlers, stated, n);
            }
        }
        let raw = match router.framework {
            "go-beego" => beego_path(&raw),
            _ => raw,
        };
        // A router given as the handler is mounted, not called.
        if let Some((last, _)) = handlers.last() {
            if let Some((child, wraps)) = inner_router(last, 0) {
                let mut before = handlers[..handlers.len() - 1].to_vec();
                before.extend(wraps);
                self.mount(router, &raw, &child, before);
                return None;
            }
        }
        if self.log.regs.len() >= MAX_REGISTRATIONS {
            self.reached("number of routes", Some(n));
            return None;
        }
        // The files of a folder.
        let mut methods = methods;
        if handlers
            .last()
            .is_some_and(|(h, _)| stdlib::is_file_server(h))
        {
            handlers.pop();
            if methods.is_empty() {
                methods = vec!["GET".to_owned()];
            }
            stated = served_files(None, stated);
            // `handlers` holds what runs before, so an empty place follows.
            handlers.push((Val::unknown(), String::new()));
        }
        // Behind such a pattern the handler may tell addresses apart itself.
        if router.framework == "go-net-http" && raw.ends_with('/') && !stated.own_path {
            let last = handlers.last().map(|(h, _)| h.clone());
            for path in last
                .iter()
                .flat_map(|h| self.compared_paths(h))
                .collect::<Vec<_>>()
            {
                let stated = Stated {
                    own_path: true,
                    ..stated.clone()
                };
                self.register(
                    router,
                    Some(methods.clone()),
                    &path,
                    handlers.clone(),
                    stated,
                    n,
                );
            }
        }
        // A pattern of the standard library that ends in a slash is a prefix.
        let raw = if router.framework == "go-net-http" && raw.len() > 1 && raw.ends_with('/') {
            format!("{raw}*")
        } else {
            raw
        };
        stated.notes.extend(router.notes.iter().cloned());
        let (file, line, library) = self.position(Some(path), n);
        let text = self.own_text(n);
        self.log.regs.push(Reg {
            kind: Kind::Route,
            methods,
            path: join(router.framework, &router.prefix, &raw),
            router: router.clone(),
            handlers,
            file,
            line,
            library,
            text,
            stated,
        });
        self.earned();
        Some(self.log.regs.len() - 1)
    }

    pub fn mount(
        &mut self,
        parent: &RouterVal,
        path: &str,
        child: &RouterVal,
        before: Vec<(Val, String)>,
    ) {
        if child.app == parent.app {
            return;
        }
        let path = path
            .trim_end_matches("/*")
            .trim_end_matches("*")
            .trim_end_matches('/');
        let strips = matches!(
            parent.framework,
            "go-chi" | "go-fiber" | "go-iris" | "go-hertz"
        );
        let mounted = join(parent.framework, &parent.prefix, path);
        let mounted = mounted.trim_end_matches('/').to_owned();
        let (path, whole_path) = match &child.strip {
            Some(strip) => (strip.trim_end_matches('/').to_owned(), false),
            None => (mounted, !strips),
        };
        self.log.mounts.push(Mount {
            child: child.app,
            router: parent.clone(),
            path,
            whole_path,
            before,
            seq: self.log.regs.len(),
        });
    }

    pub fn add_use(
        &mut self,
        router: &RouterVal,
        path: &str,
        handlers: Vec<(Val, String)>,
        n: &Nd,
    ) {
        if handlers.is_empty() {
            return;
        }
        let (file, line, library) = self.position(None, n);
        let text = self.own_text(n);
        self.log.regs.push(Reg {
            kind: Kind::Use,
            methods: Vec::new(),
            path: join(router.framework, &router.prefix, path),
            router: router.clone(),
            handlers,
            file,
            line,
            library,
            text,
            stated: Stated::default(),
        });
    }

    /// The HTTP methods a value names: one, a list, or `None` when not known.
    pub fn methods_of(&self, val: &Val) -> Option<Vec<String>> {
        let mut out = Vec::new();
        for option in val.options() {
            match &option.k {
                K::Str(text) => {
                    for word in text.split([' ', ',']).filter(|w| !w.is_empty()) {
                        let word = word.to_ascii_uppercase();
                        if matches!(word.as_str(), "*" | "ANY" | "ALL") {
                            return Some(Vec::new());
                        }
                        out.push(word);
                    }
                }
                K::List(items) | K::Tuple(items) => {
                    for item in items.iter() {
                        out.extend(self.methods_of(item)?);
                    }
                }
                K::Nil => {}
                _ => return None,
            }
        }
        Some(out)
    }

    // ---- calls on routers ---------------------------------------------------

    /// The router in a struct such as `type App struct { *fiber.App }`, which
    /// has all methods of the router that it does not define itself.
    fn embedded_router(&mut self, base: &Val, name: &str, depth: u8) -> Option<Rc<RouterVal>> {
        let own = base
            .ty
            .base()
            .named()
            .is_some_and(|t| self.repo.is_own(&t.pkg));
        if depth > 2 || !own || self.own_method(&base.ty, name) {
            return None;
        }
        let Ty::Struct(body, binds) = self.repo.underlying(base.ty.base()) else {
            return None;
        };
        let fields = self.repo.struct_fields(&body, &binds);
        for (field, _) in fields.iter().filter(|(_, embedded)| *embedded) {
            let inner = self.field(base, &field.go_name).real();
            if let Some(router) = inner.options().iter().find_map(|v| match &v.k {
                K::Router(router) => Some(Rc::clone(router)),
                _ => None,
            }) {
                return Some(router);
            }
            if let Some(framework) = stdlib::router_type(&field.ty) {
                return Some(self.log.implied_router(framework));
            }
            let inner = if inner.ty.is_unknown() {
                Val::of(field.ty.clone())
            } else {
                inner
            };
            if let Some(router) = self.embedded_router(&inner, name, depth + 1) {
                return Some(router);
            }
        }
        None
    }

    /// The router behind the receiver of a call.
    fn as_router(
        &mut self,
        operand: &Nd,
        base: &Val,
        name: &str,
        args: &[Val],
    ) -> Option<Rc<RouterVal>> {
        for option in base.options() {
            if let K::Router(router) = &option.k {
                return Some(Rc::clone(router));
            }
        }
        if let Some(framework) = stdlib::router_type(&base.ty) {
            return Some(self.log.implied_router(framework));
        }
        if let Some(router) = self.embedded_router(base, name, 0) {
            return Some(router);
        }
        // Without a type, the shape of the call has to be convincing.
        if !is_register_name(name) || !matches!(base.k, K::None | K::Extern(_)) {
            return None;
        }
        let known_type = base
            .ty
            .named()
            .is_some_and(|t| self.repo.pkg(&t.pkg).is_some() || !t.pkg.contains('.'));
        if known_type || !(base.ty.named().is_some() || base.ty.is_unknown()) {
            return None;
        }
        let owner = operand
            .text()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .trim_end_matches("()")
            .to_ascii_lowercase();
        let not_router = [
            "client", "cache", "redis", "db", "store", "header", "req", "resp", "session", "viper",
            "config", "repo", "http", "query", "params", "ctx", "wg", "set", "map",
        ];
        if not_router.iter().any(|w| owner.contains(w)) && !owner.contains("route") {
            return None;
        }
        let looks = [
            "app", "route", "group", "mux", "api", "server", "srv", "engine", "web",
        ]
        .iter()
        .any(|w| owner.contains(w))
            || matches!(
                owner.as_str(),
                "r" | "e" | "g" | "v1" | "v2" | "v3" | "m" | "s" | "h"
            );
        let first = args.first();
        let path = first.and_then(Val::as_str);
        let groups = matches!(name, "Group" | "Use" | "With" | "Route" | "Mount" | "Party");
        let convincing = if groups {
            looks && !args.is_empty()
        } else {
            args.len() >= 2
                && (looks || path.is_some_and(|p| p.starts_with('/')))
                && args.last().is_some_and(may_handle)
        };
        convincing.then(|| {
            // An unresolved Fiber app is told by its helpers' types; anything
            // else is only known by its shape.
            let framework = self.guess_framework(operand);
            self.log.implied_router(framework)
        })
    }

    /// The framework a file imports, for a router whose type is not known.
    fn guess_framework(&self, n: &Nd) -> &'static str {
        let mut found = "generic";
        for spec in GoRepo::imports(&n.f) {
            let path = spec.field_text("path");
            for (part, framework) in [
                ("gofiber/fiber", "go-fiber"),
                ("gin-gonic/gin", "go-gin"),
                ("labstack/echo", "go-echo"),
                ("go-chi/chi", "go-chi"),
                ("gorilla/mux", "go-gorilla-mux"),
                ("cloudwego/hertz", "go-hertz"),
                ("kataras/iris", "go-iris"),
                ("julienschmidt/httprouter", "go-httprouter"),
            ] {
                if path.contains(part) {
                    found = framework;
                }
            }
        }
        if found == "generic" && n.f.src.contains("fiber.") {
            found = "go-fiber";
        }
        found
    }

    /// A method call that may concern routes. `None` when it does not.
    #[allow(clippy::too_many_arguments)]
    pub fn route_call(
        &mut self,
        env: &mut Env,
        operand: &Nd,
        base: &Val,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        if self.rec.is_some() {
            return None;
        }
        if let K::Reg(index) = base.k {
            if self.log.regs[index].router.framework == "go-restful" {
                return Some(self.restful_builder(env, index, name, args, nodes, n));
            }
            return Some(self.describe(index, name, args, nodes, n));
        }
        if let Some(val) = restful::parameter_call(base, name, args) {
            return Some(val);
        }
        let router = self.as_router(operand, base, name, args)?;
        self.log.seen.insert(n.id());
        match router.framework {
            "go-beego" => return Some(self.beego_router(&router, name, args, nodes, n)),
            "go-restful" => return Some(self.restful_router(&router, name, args, nodes, n)),
            "go-huma" => return Some(self.huma_router(&router, name, args, nodes)),
            "go-zero" => return Some(self.gozero_router(&router, name, args, nodes, n)),
            _ => {}
        }
        self.router_call(env, &router, name, args, nodes, n)
    }

    #[allow(clippy::too_many_arguments)]
    fn router_call(
        &mut self,
        env: &mut Env,
        router: &Rc<RouterVal>,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        let same = || Val::with(Ty::Unknown, K::Router(Rc::clone(router)));
        let blank = Val::str("");
        let first = args.first().unwrap_or(&blank);
        let name = match router.framework {
            "go-hertz" => name.strip_suffix("EX").unwrap_or(name),
            _ => name,
        };
        // Elsewhere a method of this name reads the query.
        let query = name == "Query" && matches!(router.framework, "go-fiber" | "go-chi");
        let method = if matches!(name, "Any" | "All") {
            Some(Vec::new())
        } else if query {
            Some(vec!["QUERY".to_owned()])
        } else {
            verb(name).map(|m| vec![m.to_owned()])
        };
        if let Some(methods) = method {
            // `app.Route("/x").Get(handler)` has said the path already.
            let (path, from) = if may_be_path(first) {
                (first, 1)
            } else {
                (&blank, 0)
            };
            let handlers = self.ordered(router, args, nodes, from);
            if handlers.is_empty() {
                return Some(Val::unknown());
            }
            let index = self.register(router, Some(methods), path, handlers, Stated::default(), n);
            return Some(match (index, from) {
                (_, 0) => same(),
                (Some(i), _) if !matches!(router.framework, "go-fiber" | "go-gin") => {
                    Val::with(Ty::Unknown, K::Reg(i))
                }
                _ => same(),
            });
        }
        match name {
            "Handle" if router.framework == "go-iris" && args.len() == 1 => {
                self.mvc_controller(env, router, first, n);
                Some(same())
            }
            "Handle" | "HandleFunc" | "Handler" | "HandlerFunc" | "Method" | "MethodFunc"
            | "Add" | "Match" => {
                let takes_method = match router.framework {
                    "go-net-http" | "go-gorilla-mux" => false,
                    "go-chi" => matches!(name, "Method" | "MethodFunc"),
                    _ => args.len() >= 3 || matches!(name, "Add" | "Match"),
                };
                let (methods, at) = if takes_method {
                    (self.methods_of(first), 1)
                } else {
                    (Some(Vec::new()), 0)
                };
                let path = args.get(at)?;
                let handlers = self.ordered(router, args, nodes, at + 1);
                let index = self.register(router, methods, path, handlers, Stated::default(), n);
                Some(index.map_or_else(Val::unknown, |i| Val::with(Ty::Unknown, K::Reg(i))))
            }
            // `app.PartyConfigure("/seeds", new(Seeds))`, whose `Configure` gets
            // the party.
            "PartyConfigure" | "API" if router.framework == "go-iris" => {
                let path = self.group_path(first, n)?;
                let inner = router_val(self.log.inner(router, &path, Vec::new()));
                for (part, _) in self.handlers(args, nodes, 1) {
                    let setup = match part.func() {
                        Some(_) => Some(part),
                        None => self.method_value(&part, "Configure"),
                    };
                    match setup {
                        Some(setup) => {
                            self.apply(env, &setup, vec![inner.clone()], n);
                        }
                        None => self.need(None, n, "The source of this part is not available."),
                    }
                }
                Some(if name == "API" { same() } else { inner })
            }
            "CreateRoutes" if router.framework == "go-iris" => {
                let methods = self.methods_of(first);
                let handlers = self.handlers(args, nodes, 2);
                self.register(
                    router,
                    methods,
                    args.get(1)?,
                    handlers,
                    Stated::default(),
                    n,
                );
                Some(Val::unknown())
            }
            "HandleMany" => {
                let methods = self.methods_of(first);
                let paths = args.get(1).and_then(Val::as_str).unwrap_or("").to_owned();
                for path in paths.split_whitespace() {
                    let path = Val {
                        at: args.get(1).and_then(|a| a.at.clone()),
                        ..Val::str(path)
                    };
                    let handlers = self.handlers(args, nodes, 2);
                    self.register(
                        router,
                        methods.clone(),
                        &path,
                        handlers,
                        Stated::default(),
                        n,
                    );
                }
                Some(Val::unknown())
            }
            "WWW" if router.framework == "go-iris" => {
                let mut inner = self.log.inner(router, "", Vec::new());
                inner.host = Some("www.*".to_owned());
                Some(router_val(inner))
            }
            "Group" | "Party" | "Route" | "PartyFunc" | "RouteChain" | "Host" | "Domain"
            | "Subdomain"
                if (name, router.framework) != ("Host", "go-gorilla-mux") =>
            {
                let named_host = matches!(name, "Host" | "Domain" | "Subdomain");
                let has_path = may_be_path(first) && !args.is_empty();
                let path = if has_path && !named_host {
                    match self.group_path(first, n) {
                        Some(path) => path,
                        None => return Some(Val::unknown()),
                    }
                } else {
                    String::new()
                };
                let mut before = self.handlers(args, nodes, usize::from(has_path));
                before.retain(|(h, _)| !is_label(h));
                // `Route("/x", func(r) { ... })` fills the group itself. A name can
                // follow the function.
                let body = match name {
                    "Route" | "PartyFunc" => before.pop(),
                    "Group" if router.framework == "go-chi" => before.pop(),
                    _ => None,
                };
                let mut inner = self.log.inner(router, &path, before);
                if named_host {
                    inner.host = first.as_str().map(str::to_owned).or(inner.host);
                }
                if has_path && first.options().len() > 1 {
                    inner.notes.push(CAN_CHANGE.to_owned());
                }
                let val = router_val(inner);
                if let Some((body, _)) = body {
                    self.apply(env, &body, vec![val.clone()], n);
                }
                Some(val)
            }
            "With" => {
                let before = self.handlers(args, nodes, 0);
                Some(router_val(self.log.inner(router, "", before)))
            }
            "Use" | "UseRouter" | "UseGlobal" | "Pre" | "UseHandler" | "UseHandlerFunc" => {
                let (path, from) = match (first.as_str(), &first.k) {
                    (Some(path), _) => (path.to_owned(), 1),
                    // `app.Use([]string{"/a", "/b"}, check)`
                    (None, K::List(paths)) if paths.iter().any(|p| p.as_str().is_some()) => {
                        for path in paths.iter() {
                            let mut args = args.to_vec();
                            args[0] = path.clone();
                            self.router_call(env, router, name, &args, nodes, n);
                        }
                        return Some(same());
                    }
                    _ => (String::new(), 0),
                };
                let mut rest = Vec::new();
                for (val, text) in self.handlers(args, nodes, from) {
                    // `app.Use("/v1", other)` mounts another application.
                    if let K::Router(child) = &val.k {
                        self.mount(router, &path, &child.clone(), Vec::new());
                    } else if stdlib::is_file_server(&val) {
                        let files = Val {
                            at: first.at.clone(),
                            ..Val::str(format!("{}/*", path.trim_end_matches('/')))
                        };
                        self.register(
                            router,
                            Some(Vec::new()),
                            &files,
                            vec![(val, text)],
                            Stated::default(),
                            n,
                        );
                    } else {
                        rest.push((val, text));
                    }
                }
                self.add_use(router, &path, rest, n);
                Some(same())
            }
            "Mount" => {
                let path = self.group_path(first, n)?;
                let handler = args.get(1).cloned().unwrap_or_else(Val::unknown);
                match inner_router(&handler, 0) {
                    Some((child, before)) => self.mount(router, &path, &child, before),
                    None => {
                        let text = Val::str(format!("{}/*", path.trim_end_matches('/')));
                        let handlers = self.handlers(args, nodes, 1);
                        self.register(
                            router,
                            Some(Vec::new()),
                            &text,
                            handlers,
                            Stated::default(),
                            n,
                        );
                    }
                }
                Some(same())
            }
            "Static" | "StaticFS" | "HandleDir" | "ServeFiles" | "StaticFile" | "StaticFileFS"
            | "File" | "FileFS" => {
                self.static_files(router, name, args, n);
                Some(same())
            }
            "PathPrefix" | "Path" | "Methods" | "NewRoute" | "Headers" | "Queries" | "Schemes"
            | "Host"
                if router.framework == "go-gorilla-mux" =>
            {
                let (file, line, library) = self.position(args.first(), n);
                self.log.regs.push(Reg {
                    kind: Kind::Draft,
                    methods: Vec::new(),
                    path: router.prefix.clone(),
                    router: router.as_ref().clone(),
                    handlers: Vec::new(),
                    file,
                    line,
                    library,
                    text: self.own_text(n),
                    stated: Stated::default(),
                });
                let index = self.log.regs.len() - 1;
                Some(self.describe(index, name, args, nodes, n))
            }
            "Name" | "StrictSlash" | "SkipClean" | "UseEncodedPath" | "SetName" => Some(same()),
            // An Iris application, or a controller application on a party, gives
            // itself back.
            "Configure" | "ConfigureContainer" if router.framework == "go-iris" => {
                for (setup, _) in self.handlers(args, nodes, 0) {
                    self.apply(env, &setup, vec![same()], n);
                }
                Some(same())
            }
            "HandleError"
            | "Register"
            | "RegisterDependency"
            | "Clone"
            | "SortByNumMethods"
            | "EnableStructDependents"
            | "SetRegisterRule"
            | "SetExecutionRules"
            | "AllowMethods"
            | "Validator"
            | "SetControllersNoLog"
            | "Done"
            | "UseOnce"
            | "UseError"
            | "RegisterView"
            | "Layout"
            | "Reset"
            | "AllowOrigin"
            | "Compression"
            | "Health"
            | "Timeout"
            | "Middlewares"
            | "Services"
            | "EnableStrictMode"
            | "ResetRouterFilters"
            | "DoneGlobal"
            | "Fallback"
                if router.framework == "go-iris" =>
            {
                Some(same())
            }
            // What a missing page answers is not a route.
            "NoRoute" | "NoMethod" | "NotFound" | "MethodNotAllowed" | "RouteNotFound"
            | "OnErrorCode" | "OnAnyErrorCode" => Some(Val::unknown()),
            _ => None,
        }
    }

    /// Echo names the handler before its middleware; the others after.
    fn ordered(
        &self,
        router: &RouterVal,
        args: &[Val],
        nodes: &[Nd],
        from: usize,
    ) -> Vec<(Val, String)> {
        let mut handlers = self.handlers(args, nodes, from);
        if router.controller.is_none() {
            handlers.retain(|(h, _)| !is_label(h));
        }
        if router.framework == "go-echo" && handlers.len() > 1 {
            handlers.rotate_left(1);
        }
        handlers
    }

    fn group_path(&mut self, path: &Val, n: &Nd) -> Option<String> {
        let options = path.options();
        let known: Vec<&str> = options.iter().filter_map(Val::as_str).collect();
        match (known.as_slice(), options.len()) {
            ([only], _) => Some((*only).to_owned()),
            (_, 1) => {
                self.need(
                    None,
                    n,
                    "The path of this group is put together while the service runs.",
                );
                None
            }
            _ => {
                self.need(None, n, "The path of this group depends on a condition.");
                None
            }
        }
    }

    pub fn static_files(&mut self, router: &RouterVal, name: &str, args: &[Val], n: &Nd) {
        let Some(path) = args.first() else {
            return;
        };
        let one = matches!(name, "StaticFile" | "StaticFileFS" | "File" | "FileFS");
        let path = match path.as_str() {
            Some(text) if !one && !text.contains('*') => {
                let wild = match router.framework {
                    "go-gin" | "go-hertz" => "*filepath",
                    "go-iris" => "{file:path}",
                    _ => "*",
                };
                Val {
                    at: path.at.clone(),
                    ..Val::str(format!("{}/{wild}", text.trim_end_matches('/')))
                }
            }
            _ => path.clone(),
        };
        let mut methods = vec!["GET".to_owned()];
        if matches!(
            router.framework,
            "go-gin" | "go-hertz" | "go-iris" | "go-fiber"
        ) {
            methods.push("HEAD".to_owned());
        }
        let file = args.get(1).and_then(Val::as_str).filter(|_| one);
        let stated = served_files(file, Stated::default());
        self.register(router, Some(methods), &path, Vec::new(), stated, n);
    }

    /// Methods of a route that is described step by step.
    fn describe(&mut self, index: usize, name: &str, args: &[Val], nodes: &[Nd], n: &Nd) -> Val {
        let same = Val::with(Ty::Unknown, K::Reg(index));
        self.log.seen.insert(n.id());
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        match name {
            "Methods" => {
                let list = Val::with(Ty::Unknown, K::List(Rc::new(args.to_vec())));
                let list = Val::with(
                    Ty::Unknown,
                    K::List(Rc::new(
                        self.handlers(std::slice::from_ref(&list), &[], 0)
                            .into_iter()
                            .map(|(v, _)| v)
                            .collect(),
                    )),
                );
                match self.methods_of(&list) {
                    Some(methods) => self.log.regs[index].methods = methods,
                    None => self.need(None, n, "The HTTP method is chosen while the service runs."),
                }
            }
            "Host" => {
                let host = first.as_str().map(str::to_owned);
                let router = &mut self.log.regs[index].router;
                router.host = host.or(router.host.take());
            }
            "Path" | "PathPrefix" => match first.as_str() {
                Some(path) => {
                    let framework = self.log.regs[index].router.framework;
                    let reg = &mut self.log.regs[index];
                    reg.path = join(framework, &reg.path, path);
                    if name == "PathPrefix" {
                        // A prefix route matches everything below it.
                        reg.stated.operation_id = None;
                        reg.text.push_str(PREFIX_MARK);
                    }
                }
                None => self.need(
                    None,
                    n,
                    "The path of this route is put together while the service runs.",
                ),
            },
            "Queries" => {
                for pair in args.chunks(2) {
                    if let Some(name) = pair[0].as_str() {
                        self.log.regs[index].stated.params.push(ParamUse {
                            place: crate::model::Place::Query,
                            name: name.to_owned(),
                            ty: Ty::Basic("string"),
                            format: None,
                            default: None,
                            rules: "required".to_owned(),
                            description: None,
                        });
                    }
                }
            }
            "Headers" | "HeadersRegexp" => {
                // Without these the route does not match at all.
                for pair in args.chunks(2) {
                    if let Some(name) = pair[0].as_str() {
                        self.log.regs[index].stated.params.push(ParamUse {
                            place: crate::model::Place::Header,
                            name: name.to_owned(),
                            ty: Ty::Basic("string"),
                            format: None,
                            default: None,
                            rules: "required".to_owned(),
                            description: None,
                        });
                    }
                }
            }
            "Handler" | "HandlerFunc" => {
                let handlers = self.handlers(args, nodes, 0);
                let prefix = self.log.regs[index].text.contains(PREFIX_MARK);
                if let Some((child, before)) = handlers.last().and_then(|(h, _)| inner_router(h, 0))
                {
                    let router = self.log.regs[index].router.clone();
                    let path = self.log.regs[index].path.clone();
                    let path = path
                        .strip_prefix(router.prefix.as_str())
                        .unwrap_or(&path)
                        .to_owned();
                    self.log.regs[index].kind = Kind::Dropped;
                    self.mount(&router, &path, &child, before);
                    return same;
                }
                let files = handlers
                    .last()
                    .is_some_and(|(h, _)| stdlib::is_file_server(h));
                let reg = &mut self.log.regs[index];
                reg.kind = Kind::Route;
                reg.handlers = handlers;
                if files {
                    if reg.methods.is_empty() {
                        reg.methods = vec!["GET".to_owned()];
                    }
                    reg.stated = served_files(None, std::mem::take(&mut reg.stated));
                }
                if prefix && !reg.path.ends_with(":.*}") {
                    reg.path = format!("{}/*", reg.path.trim_end_matches('/'));
                }
            }
            "Subrouter" => {
                let (router, path, methods) = {
                    let reg = &mut self.log.regs[index];
                    reg.kind = Kind::Dropped;
                    (reg.router.clone(), reg.path.clone(), reg.methods.clone())
                };
                let mut inner = self.log.inner(&router, "", Vec::new());
                inner.prefix = path;
                if !methods.is_empty() {
                    inner.methods = methods;
                }
                return router_val(inner);
            }
            _ => {}
        }
        same
    }

    /// The request or a router went to a function that cannot be read, or a
    /// path and a handler went to something unknown.
    pub fn unread_registration(&mut self, env: &mut Env, name: &str, args: &[Val], n: &Nd) {
        if self.rec.is_some() {
            return;
        }
        // A closure given away may be what fills the router.
        for arg in args {
            let closure = arg
                .func()
                .filter(|f| f.node.is("func_literal") && self.registers(&f.node))
                .map(Rc::clone);
            if let Some(f) = closure {
                self.run_alone(&f, Some(n));
            }
        }
        let router = args.iter().find_map(|a| match &a.k {
            K::Router(r) => Some(Rc::clone(r)),
            _ => stdlib::router_type(&a.ty).map(|f| self.log.implied_router(f)),
        });
        let lower = name.to_ascii_lowercase();
        let path = args.iter().find(|a| {
            a.as_str()
                .is_some_and(|p| looks_like_route_path(p) && p.contains('/'))
        });
        let checks = [
            "filter",
            "middleware",
            "auth",
            "guard",
            "limit",
            "cors",
            "jwt",
            "check",
        ]
        .iter()
        .any(|w| lower.contains(w));
        let Some(router) = router else {
            let handler = args.iter().any(|a| matches!(a.k, K::Func(_)));
            if path.is_some() && handler && is_register_name(name) && verb(name).is_some() {
                self.need(
                    path,
                    n,
                    "This looks like a route of a library that cannot be read.",
                );
            }
            return;
        };
        let _ = env;
        match path {
            Some(path) if checks => {
                let raw = path.as_str().unwrap_or("").to_owned();
                let (file, line, library) = self.position(Some(path), n);
                let text = self.own_text(n);
                let handlers = vec![(
                    Val::with(
                        Ty::Unknown,
                        K::Extern(Rc::new((String::new(), name.to_owned()))),
                    ),
                    text.clone(),
                )];
                self.log.regs.push(Reg {
                    kind: Kind::Filter,
                    methods: Vec::new(),
                    path: join(router.framework, &router.prefix, &raw),
                    router: router.as_ref().clone(),
                    handlers,
                    file,
                    line,
                    library,
                    text,
                    stated: Stated::default(),
                });
            }
            Some(path) => self.need(
                Some(path),
                n,
                "This route is registered by a function whose source is not available.",
            ),
            None if checks => {
                let text = self.own_text(n);
                let check = Val::with(
                    Ty::Unknown,
                    K::Extern(Rc::new((String::new(), name.to_owned()))),
                );
                self.add_use(&router, "", vec![(check, text)], n);
            }
            None => {
                let harmless = [
                    "listen", "serve", "run", "start", "shutdown", "stop", "close", "new", "print",
                    "log", "wrap", "append", "test", "init", "store", "trace", "recover",
                ];
                if !harmless.iter().any(|w| lower.contains(w)) {
                    self.need(
                        None,
                        n,
                        "This function gets the router and may add routes, but its source is not available.",
                    );
                }
            }
        }
    }

    /// Package-level functions of the frameworks.
    pub fn framework_call(
        &mut self,
        env: &mut Env,
        pkg: &str,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        if let Some(framework) = stdlib::makes_router(pkg, name) {
            let router = self.log.new_router(framework);
            let app = router.app as usize;
            // `fiber.New(fiber.Config{ErrorHandler: ...})`
            self.log.apps[app].error_handler = first.known_field("ErrorHandler").cloned();
            return Some(router_val(router));
        }
        if stdlib::is_fiber(pkg) && name == "NewError" {
            return Some(stdlib::http_error(pkg, first.clone(), args.get(1).cloned()));
        }
        if stdlib::is_echo(pkg) {
            match name {
                "NewHTTPError" => {
                    return Some(stdlib::http_error(pkg, first.clone(), args.get(1).cloned()));
                }
                "WrapHandler" | "WrapMiddleware" => return Some(first.clone()),
                _ => {}
            }
            if let Some(val) = self.echo_function(name, args) {
                return Some(val);
            }
        }
        if stdlib::is_render(pkg) {
            return self.render_function(env, name, args, n);
        }
        if stdlib::is_iris(pkg) {
            if name == "NewProblem" {
                return Some(super::iris_mvc::new_problem());
            }
            // `versioning.NewGroup(party, ">=1")` is the party for that version.
            if pkg.ends_with("/versioning") && name == "NewGroup" {
                return Some(first.clone());
            }
            if pkg.ends_with("/mvc") {
                return self.mvc_function(env, name, args, nodes, n);
            }
        }
        if stdlib::is_http(pkg) {
            return self.http_function(name, args, nodes, n);
        }
        if (pkg.contains("go-chi/chi") || pkg == "chi") && name == "URLParam" {
            let key = args.get(1).cloned().unwrap_or_else(Val::unknown);
            return Some(self.param(crate::model::Place::Path, &key, Ty::Basic("string"), None));
        }
        if (pkg == "mux" || pkg == "github.com/gorilla/mux") && name == "Vars" {
            let map = Ty::Map(Rc::new(Ty::Basic("string")), Rc::new(Ty::Basic("string")));
            return Some(Val::from_request(map, super::value::Src::PathMap));
        }
        if pkg.ends_with("httprouter") && name == "ParamsFromContext" {
            return Some(Val::with(
                named(pkg, "Params"),
                K::Ctx(super::value::Fw::RouterParams),
            ));
        }
        if (pkg == "gin" || pkg.contains("gin-gonic/gin")) && matches!(name, "WrapF" | "WrapH") {
            return Some(first.clone());
        }
        // Adapters that turn one kind of handler into another.
        if pkg.contains("adaptor")
            && matches!(name, "HTTPHandler" | "HTTPHandlerFunc" | "HertzHandler")
        {
            return Some(first.clone());
        }
        if stdlib::is_beego(pkg) {
            return self.beego_function(name, args, nodes, n);
        }
        if stdlib::is_restful(pkg) {
            return self.restful_function(name, args, nodes, n);
        }
        if stdlib::is_huma(pkg) || pkg.contains("danielgtaylor/huma") {
            return self.huma_function(env, pkg, name, args, nodes, n);
        }
        self.gozero_function(pkg, name, args)
    }

    fn http_function(&mut self, name: &str, args: &[Val], nodes: &[Nd], n: &Nd) -> Option<Val> {
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let text = || ReplyBody::Value(Val::of(Ty::Basic("string")));
        Some(match name {
            "Handle" | "HandleFunc" => {
                self.log.seen.insert(n.id());
                if self.rec.is_none() {
                    let router = self.log.default_router("go-net-http");
                    let handlers = self.handlers(args, nodes, 1);
                    self.register(
                        &router,
                        Some(Vec::new()),
                        first,
                        handlers,
                        Stated::default(),
                        n,
                    );
                }
                Val::unknown()
            }
            "StripPrefix" | "TimeoutHandler" | "MaxBytesHandler" => {
                let at = usize::from(name == "StripPrefix");
                let handler = args.get(at)?.clone();
                // `apiPath` with or without what the settings put before it.
                let known: Vec<Val> = first.options();
                let mut known = known.iter().filter_map(Val::as_str);
                let prefix = known.next().filter(|_| known.next().is_none());
                match (inner_router(&handler, 0), prefix) {
                    (Some((mut router, wraps)), Some(prefix)) => {
                        router.strip = Some(prefix.to_owned());
                        router.wraps = wraps;
                        router_val(router)
                    }
                    _ => handler,
                }
            }
            "ListenAndServe" | "Serve" | "ListenAndServeTLS" | "ServeTLS" => {
                let at = if name == "ListenAndServeTLS" { 3 } else { 1 };
                if let Some(handler) = args.get(at) {
                    self.outermost(handler);
                }
                Val::of(Ty::Basic("error"))
            }
            "Error" => {
                let status = args.get(2).cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(&status), Some("text/plain"), text())
            }
            "NotFound" => self.reply(Some(&Val::int(404)), Some("text/plain"), text()),
            "Redirect" => {
                let status = args.get(3).cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(&status), None, ReplyBody::None)
            }
            "ServeFile" | "ServeContent" => self.send_file(None, args.get(2)),
            "ServeFileFS" => self.send_file(None, args.get(3)),
            "MaxBytesReader" => args.get(1)?.clone(),
            "StatusText" => Val::of(Ty::Basic("string")),
            _ => return None,
        })
    }

    // ---- entries --------------------------------------------------------------

    /// Whether a function's text contains a registration.
    pub fn registers(&mut self, node: &Nd) -> bool {
        if let Some(known) = self.log.registers.get(&node.id()) {
            return *known;
        }
        let found = node.all("call_expression").iter().any(|c| {
            let Some(f) = c.field("function").filter(|f| f.is("selector_expression")) else {
                return false;
            };
            let args = c.field("arguments").map(|a| a.kids()).unwrap_or_default();
            let name = f.field_text("field");
            let query = name == "Query"
                && args.len() > 1
                && args[0]
                    .text()
                    .trim_start_matches(['"', '`'])
                    .starts_with('/');
            let serves = matches!(
                name.as_str(),
                "ListenAndServe" | "ListenAndServeTLS" | "Serve" | "ServeTLS"
            );
            !args.is_empty() && (is_register_name(&name) || query || serves)
                || self.repo.library_makes_router(&f)
        }) || node
            .all("composite_literal")
            .iter()
            .any(|c| c.field_text("type") == "http.Server");
        // `group("/seeds", func() { addSeeds(r) })`
        let found = found
            || node.is("func_literal")
                && !self.repo.called_keys(node).is_disjoint(&self.log.lead_keys);
        self.log.registers.insert(node.id(), found);
        found
    }

    /// Note a closure that registers routes, to run it when nothing else does.
    pub fn note_closure(&mut self, val: &Val) {
        if self.rec.is_some() {
            return;
        }
        if let Some(f) = val.func() {
            if self.registers(&f.node.clone()) {
                self.log.pending.push(Rc::clone(f));
            }
        }
    }

    /// Call a function with arguments only its types tell of.
    fn run_alone(&mut self, f: &Rc<FnVal>, site: Option<&Nd>) {
        if self.log.visited.contains(&f.node.id()) {
            return;
        }
        let mut args = Vec::new();
        for (_, ty, _) in GoRepo::params(&f.node) {
            let ty = ty.map_or(Ty::Unknown, |t| self.repo.ty(&t, &f.binds));
            args.push(match stdlib::router_type(&ty) {
                Some(framework) => Val {
                    ty,
                    ..router_val(self.log.implied_router(framework).as_ref().clone())
                },
                None => self.shared(Val::of(ty)),
            });
        }
        self.call_fn(f, args, site);
    }

    /// Evaluate every function that leads to a registration, callers first.
    pub fn discover(&mut self) {
        let (all, starts) = self.repo.candidates();
        self.log.leads = all.iter().map(|c| c.decl.nd.id()).collect();
        self.log.lead_keys = all.iter().map(|c| entries::key(&c.decl)).collect();
        let methods = all.iter().filter(|c| c.decl.recv.is_some());
        let unclear = methods.map(|c| format!(".{}", c.decl.name));
        self.log.lead_keys.extend(unclear);
        let name = |key: &String| {
            let at = key.rfind([' ', '.']).map_or(0, |i| i + 1);
            key[at..].to_owned()
        };
        let called: HashSet<String> = all.iter().flat_map(|c| c.calls.iter().map(name)).collect();
        for pass in 0..6 {
            for c in &all {
                let root = !called.contains(&c.decl.name);
                let now = match pass {
                    // These run first, and may fill what others go through.
                    0 => c.decl.name == "init" && c.decl.recv.is_none(),
                    1 => c.decl.name == "main" && c.decl.recv.is_none(),
                    2 => root && !c.takes_router,
                    3 => !c.takes_router,
                    _ => true,
                };
                if now {
                    self.enter(&c.decl, c.adds);
                }
            }
            if pass == 0 {
                self.package_closures(&starts, true);
            }
            if pass == 3 {
                // Functions that `init` kept for later and nothing called.
                self.log.pending = std::mem::take(&mut self.log.kept);
                self.run_pending();
            }
        }
        self.package_closures(&starts, false);
    }

    /// Run one function. Of those that only call others nothing is lost when
    /// they end at a limit without a route: the others are read on their own.
    fn enter(&mut self, decl: &Rc<FnDecl>, adds: bool) {
        if self.log.visited.contains(&decl.nd.id()) || !adds && self.dry == 0 {
            return;
        }
        self.refill();
        self.log.implied.clear();
        let (regs, needs) = (self.log.regs.len(), self.log.needs.len());
        let recv = decl
            .recv
            .as_ref()
            .map(|(_, ty)| Val::of(Ty::Ptr(Rc::new(named(&decl.nd.f.pkg, ty)))));
        let recv = recv.map(|r| self.shared(r));
        let f = Rc::new(FnVal {
            node: decl.nd.clone(),
            name: decl.name.clone(),
            recv,
            targs: Vec::new(),
            binds: no_binds(),
            captured: Rc::new(HashMap::new()),
        });
        self.starting = decl.name == "init" && decl.recv.is_none();
        let given = if adds { 0 } else { self.limit_dry() };
        self.run_alone(&f, None);
        if std::mem::take(&mut self.starting) {
            let kept = std::mem::take(&mut self.log.pending);
            self.log.kept.extend(kept);
        }
        self.run_pending();
        if !adds && self.log.regs.len() == regs {
            let used = given.saturating_sub(self.steps);
            self.dry = self.dry.saturating_sub(used);
        }
        if !adds && self.log.regs.len() == regs && self.cut.take().is_some() {
            for id in std::mem::take(&mut self.entered) {
                if id != decl.nd.id() {
                    self.log.visited.remove(&id);
                }
            }
        }
        self.drop_known(regs, needs);
        self.report_cut(&decl.nd);
    }

    /// A function that nobody calls gets a router that is not known. What it
    /// adds is no news when the same lines have added it to a real one: it only
    /// lacks the prefix there. `regs` and `needs` are the numbers before.
    fn drop_known(&mut self, regs: usize, needs: usize) {
        let apps: Vec<u32> = self.log.implied.values().map(|r| r.app).collect();
        let (known, new) = self.log.regs.split_at(regs);
        if new.is_empty() && self.log.needs.len() == needs || known.is_empty() {
            return;
        }
        let known: HashSet<(String, u32)> =
            known.iter().map(|r| (r.file.clone(), r.line)).collect();
        let mut at = 0;
        self.log.regs.retain(|r| {
            at += 1;
            let unknown = matches!(r.kind, Kind::Route) && apps.contains(&r.router.app);
            at <= regs || !unknown || !known.contains(&(r.file.clone(), r.line))
        });
        let mut at = 0;
        self.log.needs.retain(|n| {
            at += 1;
            at <= needs || !known.contains(&(n.file.clone(), n.line))
        });
    }

    /// Point at the place where an entry stopped at a limit.
    fn report_cut(&mut self, entry: &Nd) {
        let Some((limit, at)) = self.cut.take() else {
            return;
        };
        self.log.truncated = true;
        let reason =
            format!("Reading stopped here at a limit ({limit}); there may be more routes.");
        self.need(None, at.as_ref().unwrap_or(entry), &reason);
    }

    fn run_pending(&mut self) {
        for _ in 0..20 {
            let pending = std::mem::take(&mut self.log.pending);
            if pending.is_empty() {
                return;
            }
            for f in pending {
                self.run_alone(&f, None);
            }
        }
        if !self.log.pending.is_empty() {
            self.log.pending.clear();
            self.reached("functions that make functions", None);
        }
    }

    /// Closures kept in package variables, as command line tools do. Those that
    /// call what adds routes go first: they are where the program starts, and
    /// know what it is called with.
    fn package_closures(&mut self, packages: &HashSet<String>, starts: bool) {
        for dir in self.repo.own_dirs() {
            let key = self.repo.dir_key(&dir);
            if !packages.contains(&key) && !self.repo.dir_has(&dir, may_hold_routes) {
                continue;
            }
            let Some(pkg) = self.repo.pkg(&key) else {
                continue;
            };
            let mut values: Vec<String> = pkg
                .values
                .values()
                .filter(|v| !v.is_const && v.value.is_some())
                .map(|v| v.name.clone())
                .collect();
            values.sort();
            for name in values {
                let decl = &pkg.values[&name];
                let Some(value) = decl.value.clone() else {
                    continue;
                };
                let calls = !value.all("func_literal").is_empty()
                    && !self
                        .repo
                        .called_keys(&value)
                        .is_disjoint(&self.log.lead_keys);
                if calls == starts && (calls || self.registers(&value)) {
                    self.refill();
                    self.log.implied.clear();
                    self.globals.remove(&(key.clone(), name.clone()));
                    self.member(&key, &name, &value);
                    self.run_pending();
                    self.report_cut(&value);
                }
            }
        }
    }

    // ---- putting it together ----------------------------------------------------

    /// Whether a Fiber handler passes the request on to the next one, itself or
    /// in a function it hands the request to: `return check(ctx, "orders")`.
    fn passes_on(
        &self,
        node: &Nd,
        context: usize,
        known: &mut HashMap<((usize, u32), usize), bool>,
    ) -> bool {
        let key = (node.id(), context);
        if let Some(answer) = known.get(&key) {
            return *answer;
        }
        // Handlers do not hand a request on this often.
        if known.len() > 5_000 {
            return false;
        }
        // One that calls itself does not pass on for that alone.
        known.insert(key, false);
        let params = GoRepo::params(node);
        let Some((name, _, _)) = params.get(context) else {
            return false;
        };
        let calls = node.all("call_expression");
        let answer = calls.iter().any(|call| {
            let Some(target) = call.field("function") else {
                return false;
            };
            let selected = target.is("selector_expression");
            if selected && target.field_text("operand") == *name {
                return target.field_text("field") == "Next";
            }
            let given = call.field("arguments").map(|a| a.kids());
            let given = given.unwrap_or_default();
            let Some(at) = given.iter().position(|a| a.text() == name) else {
                return false;
            };
            let callees = self.declared(&node.f, &target);
            !callees.is_empty() && callees.iter().all(|c| self.passes_on(&c.nd, at, known))
        });
        known.insert(key, answer);
        answer
    }

    /// The functions a call in `file` can mean, going by its text.
    fn declared(&self, file: &Rc<SrcFile>, target: &Nd) -> Vec<Rc<FnDecl>> {
        let (from, name) = if target.is("selector_expression") {
            let base = target.field_text("operand");
            (self.repo.qualifier(file, &base), target.field_text("field"))
        } else {
            (Some(file.pkg.clone()), target.text().to_owned())
        };
        let Some(from) = from else {
            // A method: those of the same package, or else of the repository.
            let near: Vec<Rc<FnDecl>> = self.repo.pkg(&file.pkg).map_or(Vec::new(), |pkg| {
                let methods = pkg.methods.values().filter_map(|m| m.get(&name));
                methods.map(Rc::clone).collect()
            });
            return if near.is_empty() {
                self.repo.methods_named(&name)
            } else {
                near
            };
        };
        let pkg = self.repo.pkg(&from);
        let found = pkg.and_then(|pkg| pkg.funcs.get(&name).map(Rc::clone));
        found.into_iter().collect()
    }

    /// Every route with its full path and what runs before it.
    pub fn routes(&mut self) -> Vec<Route> {
        let mut known = HashMap::new();
        for i in 0..self.log.regs.len() {
            let reg = &self.log.regs[i];
            let fiber = matches!(reg.router.framework, "go-fiber" | "generic");
            if reg.kind == Kind::Route && fiber {
                if let Some((last, _)) = reg.handlers.last() {
                    let passes = last.func().map(|f| self.passes_on(&f.node, 0, &mut known));
                    if passes == Some(true) {
                        self.log.regs[i].kind = Kind::Filter;
                    }
                }
            }
        }
        // A comment at a method that is registered in code only documents it.
        let method = |reg: &Reg| reg.handlers.last()?.0.func().map(|f| f.node.id());
        let in_code = |reg: &&Reg| reg.kind == Kind::Route && !reg.stated.comment;
        let in_code: HashSet<(usize, u32)> = self
            .log
            .regs
            .iter()
            .filter(in_code)
            .filter_map(method)
            .collect();
        let mut out: Vec<Route> = Vec::new();
        for (i, reg) in self.log.regs.iter().enumerate() {
            if reg.kind != Kind::Route {
                continue;
            }
            if reg.stated.comment && method(reg).is_some_and(|id| in_code.contains(&id)) {
                continue;
            }
            let mut handlers = reg.handlers.clone();
            let handler = handlers.pop();
            for (path, host, mut before) in self.placed(&reg.router, &reg.path, &reg.methods, i, 0)
            {
                before.extend(handlers.iter().cloned());
                out.push(Route {
                    methods: reg.methods.clone(),
                    path,
                    host,
                    before,
                    handler: handler.clone(),
                    app: reg.router.app,
                    reg: i,
                });
            }
        }
        // A path with only a filter on it has no route of its own.
        let mut lonely = Vec::new();
        for reg in self.log.regs.iter().filter(|r| r.kind == Kind::Filter) {
            let shape = shape(&reg.path);
            let served = out
                .iter()
                .any(|r| shape_covers(&shape, &self::shape(&r.path)));
            if !served && reg.library.is_none() {
                lonely.push((reg.file.clone(), reg.line, reg.text.clone()));
            }
        }
        for (file, line, text) in lonely {
            self.need_at(
                file,
                line,
                text,
                "Only a check is registered for this path; the route itself was not found.",
            );
        }
        out
    }

    /// Full paths and hosts of something registered on a router, one per mount
    /// point, and the middleware that runs first.
    fn placed(
        &self,
        router: &RouterVal,
        path: &str,
        methods: &[String],
        seq: usize,
        depth: u8,
    ) -> Vec<Placed> {
        let mut before = Vec::new();
        for (i, reg) in self.log.regs.iter().enumerate() {
            if reg.router.app != router.app {
                continue;
            }
            let applies = match reg.kind {
                Kind::Use => {
                    let any_order = matches!(
                        router.framework,
                        "go-gorilla-mux" | "go-restful" | "go-beego"
                    ) || (router.framework == "go-echo"
                        && reg.router.scopes.len() == 1);
                    let fiber = matches!(router.framework, "go-fiber" | "generic");
                    let scoped = reg
                        .router
                        .scopes
                        .last()
                        .is_some_and(|s| router.scopes.contains(s));
                    (any_order || i < seq)
                        && (scoped || fiber)
                        && (!fiber || under(&reg.path, path))
                }
                Kind::Filter => {
                    i < seq
                        && shape_covers(&shape(&reg.path), &shape(path))
                        && (reg.methods.is_empty()
                            || methods.is_empty()
                            || reg.methods.iter().any(|m| methods.contains(m)))
                }
                _ => false,
            };
            if applies {
                before.extend(reg.handlers.iter().cloned());
            }
        }
        before.extend(router.before.iter().cloned());
        let mounts: Vec<&Mount> = self
            .log
            .mounts
            .iter()
            .filter(|m| m.child == router.app)
            .collect();
        if mounts.is_empty() || depth > 6 {
            let outer = self.log.outer.iter().find(|(app, _)| *app == router.app);
            if let Some((_, wraps)) = outer {
                let mut all = wraps.clone();
                all.append(&mut before);
                before = all;
            }
            return vec![(path.to_owned(), router.host.clone(), before)];
        }
        let mut out = Vec::new();
        for mount in mounts {
            let whole = if mount.whole_path {
                path.to_owned()
            } else {
                join(mount.router.framework, &mount.path, path)
            };
            for (full, host, mut outer) in
                self.placed(&mount.router, &whole, methods, mount.seq, depth + 1)
            {
                outer.extend(mount.before.iter().cloned());
                outer.extend(before.iter().cloned());
                let host = router.host.clone().or(host);
                if !out.iter().any(|(p, h, _)| *p == full && *h == host) {
                    out.push((full, host, outer));
                }
            }
        }
        out
    }
}

/// Marks a Gorilla route that matches everything below its path.
const PREFIX_MARK: &str = " /*prefix*/";

const CAN_CHANGE: &str =
    "The service can use another path instead, depending on a setting or a condition.";

/// A name next to the handlers, as Hertz, Fiber and Echo take one.
fn is_label(val: &Val) -> bool {
    val.as_str().is_some() || (matches!(val.k, K::None) && val.ty.is_string())
}

/// What a route that serves files answers. `file` is set when it is always the
/// same one.
fn served_files(file: Option<&str>, stated: Stated) -> Stated {
    Stated {
        summary: stated.summary.or(Some("Static files".to_owned())),
        replies: vec![ReplyUse {
            status: Some(200),
            mime: Some(file.map_or(ANY_FILE, file_mime).to_owned()),
            body: ReplyBody::File,
            tentative: false,
            style: Style::Plain,
        }],
        complete: true,
        ..stated
    }
}

/// Beego's own signs in a path: `:id:int`, `:name:string` and `*.*`.
fn beego_path(raw: &str) -> String {
    let raw = raw.replace("*.*", ":path.:ext");
    let mut out = String::new();
    let mut rest = raw.as_str();
    while let Some(at) = rest.find([':']) {
        let (before, after) = rest.split_at(at + 1);
        out.push_str(before);
        let end = after
            .find(|c: char| !c.is_alphanumeric() && c != '_')
            .unwrap_or(after.len());
        out.push_str(&after[..end]);
        rest = &after[end..];
        for kind in [":int", ":string"] {
            if let Some(next) = rest.strip_prefix(kind).filter(|_| end > 0) {
                if !next.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    rest = next;
                }
            }
        }
    }
    out + rest
}

pub(crate) fn short(n: &Nd) -> String {
    let text: String = n.text().split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(400).collect()
}

/// `GET example.org/items/{id}` to its method, host and path.
fn split_pattern(pattern: &str) -> (Option<String>, Option<String>, String) {
    let (method, rest) = match pattern.split_once([' ', '\t']) {
        Some((method, rest)) => (Some(method.to_owned()), rest.trim()),
        None => (None, pattern),
    };
    match rest.find('/') {
        Some(at) if at > 0 => (method, Some(rest[..at].to_owned()), rest[at..].to_owned()),
        _ => (method, None, rest.to_owned()),
    }
}

fn may_be_path(val: &Val) -> bool {
    val.ty.is_string()
        || val.as_str().is_some()
        || (matches!(val.k, K::OneOf(_)) && val.options().iter().any(|v| v.as_str().is_some()))
        || (matches!(val.k, K::None | K::Extern(_))
            && !matches!(val.ty, Ty::Func(..))
            && !stdlib::is_handler_type(&val.ty)
            && val.at.as_ref().is_none_or(|a| !a.is("call_expression")))
}

/// Whether a value could be a handler.
fn may_handle(val: &Val) -> bool {
    match &val.k {
        K::Func(_) | K::Extern(_) | K::Router(_) | K::Tuple(_) => true,
        K::None => {
            val.ty.is_unknown()
                || matches!(
                    val.ty,
                    Ty::Func(..) | Ty::Tuple(_) | Ty::Named(_) | Ty::Ptr(_)
                )
        }
        _ => false,
    }
}

/// The router a handler value stands for, with the middleware wrapped around it.
pub(crate) fn inner_router(val: &Val, depth: u8) -> Option<(RouterVal, Vec<(Val, String)>)> {
    if depth > 6 {
        return None;
    }
    match &val.k {
        K::Shared(_) => inner_router(&val.real(), depth + 1),
        K::Router(router) => Some((router.as_ref().clone(), router.wraps.clone())),
        // `if r == nil { r = chi.NewRouter() }`
        K::OneOf(options) => {
            let mut routers = options.iter().filter_map(|v| inner_router(v, depth + 1));
            let first = routers.next()?;
            let same = routers.all(|(r, _)| r.app == first.0.app);
            same.then_some(first)
        }
        // A server of its own around a router.
        K::Struct { fields, .. } => {
            let mut routers = fields.iter().filter_map(|(_, v)| match &v.k {
                K::Router(router) => Some(router),
                _ => None,
            });
            let first = routers.next()?;
            if routers.any(|r| r.app != first.app) {
                return None;
            }
            Some((first.as_ref().clone(), first.wraps.clone()))
        }
        K::Func(f) if f.node.is("func_literal") => {
            // `func(w, r) { ...; next.ServeHTTP(w, r) }`
            for call in f.node.all("call_expression") {
                let Some(target) = call.field("function") else {
                    continue;
                };
                if !target.is("selector_expression") || target.field_text("field") != "ServeHTTP" {
                    continue;
                }
                let Some(inner) = f.captured.get(&target.field_text("operand")) else {
                    continue;
                };
                if let Some((router, mut wraps)) = inner_router(inner, depth + 1) {
                    wraps.insert(0, (val.clone(), f.node.text().to_owned()));
                    return Some((router, wraps));
                }
            }
            None
        }
        _ => None,
    }
}

fn shape(path: &str) -> String {
    path_shape(&to_openapi_path(path).0)
}

/// Whether a filter's path matches every request a route's path matches.
fn shape_covers(filter: &str, route: &str) -> bool {
    if filter == route {
        return true;
    }
    let (a, b): (Vec<&str>, Vec<&str>) = (filter.split('/').collect(), route.split('/').collect());
    a.len() == b.len() && a.iter().zip(&b).all(|(x, y)| x == y || *x == "{}")
}

/// Whether a path lies below a prefix, segment by segment.
fn under(prefix: &str, path: &str) -> bool {
    let prefix = shape(prefix);
    let path = shape(path);
    let prefix = prefix.trim_end_matches('/');
    if prefix.is_empty() {
        return true;
    }
    let (a, b): (Vec<&str>, Vec<&str>) = (prefix.split('/').collect(), path.split('/').collect());
    a.len() <= b.len() && a.iter().zip(&b).all(|(x, y)| x == y || *x == "{}")
}

/// Whether `at` is inside the call `n`.
fn within(at: &Nd, n: &Nd) -> bool {
    let mut node = at.clone();
    while let Some(up) = node.parent() {
        if up == *n {
            return true;
        }
        if up.is("block") {
            return false;
        }
        node = up;
    }
    false
}

/// The start of the table row or call a value is written in.
fn statement_start(at: &Nd) -> Nd {
    let mut node = at.clone();
    while let Some(up) = node.parent() {
        let climbs = match up.kind() {
            "binary_expression"
            | "parenthesized_expression"
            | "argument_list"
            | "call_expression"
            | "keyed_element" => true,
            // The value of a field, up to its row.
            "literal_element" => up.parent().is_some_and(|p| p.is("keyed_element")),
            "literal_value" => node.is("keyed_element"),
            _ => false,
        };
        if !climbs {
            break;
        }
        let row = up.is("literal_value");
        node = up;
        if row {
            break;
        }
    }
    node
}

/// A quick look at a file's text before it is parsed.
pub fn may_hold_routes(text: &str) -> bool {
    const TOKENS: &[&str] = &[
        "net/http\"",
        "gofiber/",
        "gin-gonic/",
        "labstack/echo",
        "go-chi/",
        "gorilla/mux",
        "httprouter",
        "cloudwego/hertz",
        "kataras/iris",
        "beego",
        "go-restful",
        "danielgtaylor/huma",
        "go-zero/",
        ".Get(",
        ".Post(",
        ".Put(",
        ".Delete(",
        ".Patch(",
        ".GET(",
        ".POST(",
        ".PUT(",
        ".DELETE(",
        ".PATCH(",
        ".All(",
        ".Any(",
        ".HandleFunc(",
        ".Handle(",
        ".Group(",
        ".Add(",
        ".Route(",
        "fiber.",
    ];
    TOKENS.iter().any(|t| text.contains(t))
}

/// Methods, paths and login hints of the Go services in a folder. Stays inside
/// the folder and does not read what the handlers do.
pub fn find_go_routes(root: &Path, sources: Vec<GoSource>) -> GoRoutes {
    crate::with_stack(|| go_routes(root, sources))
}

fn go_routes(root: &Path, sources: Vec<GoSource>) -> GoRoutes {
    let repo = GoRepo::new(root, sources, true);
    if repo.is_empty() {
        return GoRoutes::default();
    }
    let mut interp = Interp::new(&repo);
    interp.discover();
    let routes = interp.routes();
    let mut out = GoRoutes::default();
    for route in routes {
        let reg = &interp.log.regs[route.reg];
        let mut hint: Option<String> = None;
        for (_, text) in route.before.iter().chain(route.handler.iter()) {
            let found = detect_auth_hint_from_text(text);
            hint = merge_auth_hints(hint.as_deref(), found.as_deref());
        }
        let methods = if route.methods.is_empty() {
            vec!["ANY".to_owned()]
        } else {
            route.methods.clone()
        };
        for method in methods {
            let found = FoundRoute {
                method,
                path: route.path.clone(),
                file: reg.file.clone(),
                line: reg.line,
                framework: reg.router.framework.to_owned(),
                auth_hint: hint.clone(),
            };
            if !out.routes.contains(&found) {
                out.routes.push(found);
            }
        }
    }
    out.unresolved = std::mem::take(&mut interp.log.needs);
    out.truncated = interp.log.truncated;
    out
}
