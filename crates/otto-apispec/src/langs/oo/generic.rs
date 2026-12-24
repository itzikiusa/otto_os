//! Routes of frameworks without a reader of their own: whatever looks like a
//! route in the way all frameworks write them.
//!
//! Only what the code states is told. A call says its method and path, a method
//! with an annotation also its types; the rest is left unknown.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::annotated::*;
use super::answers::Style;
use super::common::{regex_path, verb};
use super::eval::{Frame, Val, Vm};
use super::handler::{untold, Reading, JSON, TEXT};
use super::ir::*;
use super::program::Scope;
use super::routes::{join, Login, Route, Web};
use super::schema::unwrap;
use super::text;
use crate::model::{Place, Scheme};
use crate::text::literal_colons;

/// Adds what the documentation of a method says; given the annotations of the
/// method and of its class.
type State = fn(&Web<'_>, &Vm<'_>, &Scope, (&[Anno], &[Anno]), &mut Route);

/// What tells routes from other code in one family of languages.
pub(crate) struct Habits {
    /// Frameworks that are read elsewhere. What they leave out is not a route.
    pub known: &'static [&'static str],
    /// Libraries that send requests, or test the code that answers them.
    pub clients: &'static [&'static str],
    /// Annotations of the known frameworks, where an import does not show whose
    /// an annotation is.
    pub taken: &'static [&'static str],
    /// A path as its framework writes it, as a plain template.
    pub path: fn(&str) -> String,
    /// Adds what the path says of its parameters.
    pub typed: fn(&Web<'_>, &mut Reading, &str),
    pub state: State,
    /// Looks at a call first; true when that is all there is to it.
    pub extra: fn(&mut Calls<'_, '_, '_>, u32, &Call, &str) -> bool,
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, node: usize, habits: &Habits) {
    let mounted = mounted(vm);
    triggers(w, vm, node, habits);
    for class in vm.prog.all_classes() {
        if !class.is_abstract() && !class.fq.contains('#') {
            let below = mounted.get(&class.fq).map_or("", String::as_str);
            annotated(w, vm, (node, below, habits), &class);
        }
    }
    for unit in &vm.prog.units {
        let has = |list: &[&str]| list.iter().any(|p| unit.imports_from(p));
        if has(habits.clients) {
            continue;
        }
        let scope = Scope {
            unit: Rc::clone(unit),
            class: None,
        };
        let mut calls = Calls {
            w,
            vm,
            scope,
            node,
            habits,
            seen: HashSet::new(),
            tables_only: has(habits.known),
        };
        calls.walk(&unit.stmts, "");
        for func in &unit.funcs {
            calls.walk(func.body.as_deref().unwrap_or(&[]), "");
        }
        for field in &unit.fields {
            if let Some(e) = &field.init {
                calls.expr(e, "");
            }
        }
        for class in &unit.classes {
            calls.scope.class = Some(Rc::clone(class));
            visit_class(class, &mut |e| calls.one(e, ""));
        }
    }
}

/// Classes that a call puts below a path: `mount("/api", new Orders())`,
/// `WithWebApi("/api", m => m.WithController<Orders>())`.
fn mounted(vm: &Vm<'_>) -> HashMap<String, String> {
    const NAMES: &[&str] = &[
        "mount",
        "register",
        "use",
        "route",
        "group",
        "withwebapi",
        "addcontroller",
    ];
    let mut out = HashMap::new();
    for unit in &vm.prog.units {
        let scope = Scope {
            unit: Rc::clone(unit),
            class: None,
        };
        let mut look = |e: &Expr| {
            let Some(c) = e.as_call() else { return };
            // `new WebApiModule("/api").WithController<Orders>()`
            if let (Some(Ex::New(n)), Some(ty)) = (c.recv.as_ref().map(|r| &*r.ex), c.types.first())
            {
                let path = n.args.first().and_then(|a| a.value.as_str());
                let class = vm.prog.type_class(ty, &scope);
                if let (Some(path), Some(class)) = (path.filter(|p| p.starts_with('/')), class) {
                    out.insert(class.fq.clone(), path);
                }
            }
            if !NAMES.contains(&c.name.to_ascii_lowercase().as_str()) || c.args.len() < 2 {
                return;
            }
            let path = c
                .arg(0)
                .and_then(Expr::as_str)
                .filter(|p| p.starts_with('/'));
            let Some(path) = path else { return };
            for arg in &c.args[1..] {
                visit_expr(&arg.value, &mut |e| {
                    let ty = match &*e.ex {
                        Ex::New(n) => Some(&n.ty),
                        Ex::TypeOf(t) => Some(t),
                        Ex::Call(c) => c.types.first(),
                        _ => None,
                    };
                    let class = ty.and_then(|t| vm.prog.type_class(t, &scope));
                    if let Some(class) = class {
                        out.entry(class.fq.clone()).or_insert_with(|| path.clone());
                    }
                });
            }
        };
        visit(&unit.stmts, &mut look);
        for func in &unit.funcs {
            visit(func.body.as_deref().unwrap_or(&[]), &mut look);
        }
        for class in &unit.classes {
            visit_class(class, &mut look);
        }
    }
    out
}

/// The path of a route as the document reads it. With parameters in braces, or
/// none at all, a colon inside a segment is text.
fn spelled(habits: &Habits, raw: &str) -> String {
    let path = (habits.path)(raw);
    if path.contains('{') || !path.contains("/:") {
        literal_colons(&path)
    } else {
        path
    }
}

// ---- annotations ----

/// The method an annotation such as `@Get` or `@PostEndpoint` stands for.
fn verb_anno(name: &str) -> Option<&'static str> {
    let bare = ["Mapping", "Route", "Endpoint", "Method", "Request"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(name);
    let last = text::words(bare).pop()?;
    verb(&last).filter(|_| bare.starts_with(char::is_uppercase))
}

const ROUTES: &[&str] = &[
    "Route",
    "RestRoute",
    "HttpApi",
    "RestApi",
    "Endpoint",
    "Mapping",
    "RequestMapping",
    "At",
    "Action",
    "Url",
];
const PREFIXES: &[&str] = &[
    "Path",
    "Controller",
    "RestController",
    "Route",
    "RoutePrefix",
    "Mapping",
    "RequestMapping",
    "PathPrefix",
    "Prefix",
    "Resource",
    "Endpoint",
];

/// Whether a namespace is one of the program or of the platform, not a library.
fn is_ours(vm: &Vm<'_>, path: &str) -> bool {
    let below = |pkg: &str| {
        pkg.strip_prefix(path)
            .is_some_and(|r| r.is_empty() || r.starts_with('.'))
    };
    path == "System" || path.starts_with("System.") || vm.prog.units.iter().any(|u| below(&u.pkg))
}

/// Whether an annotation is one of a library or program no reader here knows.
fn is_foreign(vm: &Vm<'_>, scope: &Scope, name: &str, habits: &Habits) -> bool {
    let unit = &scope.unit;
    if !habits.taken.is_empty() {
        // Imports name a namespace here, not the annotation.
        let of = |list: &[&str]| list.iter().any(|p| unit.imports_from(p));
        let own = vm
            .prog
            .find_class(&format!("{name}Attribute"), scope)
            .is_some();
        let other = unit.imports.iter().any(|i| !is_ours(vm, &i.path));
        let taken = habits.taken.contains(&name) && (of(habits.known) || !other);
        return own || !of(habits.clients) && !taken;
    }
    // One of the program itself, which needs no import in its own package.
    let own = vm.prog.find_class(name, scope);
    if own.is_some_and(|c| c.kind == Kind::Annotation) {
        return true;
    }
    let from = unit
        .imports
        .iter()
        .find(|i| !i.all && last_part(&i.path) == name)
        .map(|i| i.path.as_str());
    let listed = |path: &str| {
        habits.known.iter().chain(habits.clients).any(|p| {
            path.strip_prefix(p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    match from {
        Some(path) => !listed(path),
        // By a star import: it could be any of them.
        None => {
            let stars: Vec<&Import> = unit.imports.iter().filter(|i| i.all).collect();
            !stars.is_empty() && !stars.iter().any(|i| listed(&i.path))
        }
    }
}

fn annotated(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    (node, below, habits): (usize, &str, &Habits),
    class: &Rc<Class>,
) {
    let Some(scope) = vm.prog.scope_of(class) else {
        return;
    };
    let mapped = |annos: &[Anno]| {
        annos.iter().any(|a| {
            (verb_anno(&a.name).is_some() || ROUTES.contains(&a.name.as_str()))
                && is_foreign(vm, &scope, &a.name, habits)
        })
    };
    let found = actions(vm, class, &mapped);
    if found.is_empty() {
        return;
    }
    let top = class
        .annos
        .iter()
        .find(|a| PREFIXES.contains(&a.name.as_str()));
    let prefix = top.map(|a| path_of(vm, a, &scope)).unwrap_or(Ok(None));
    for action in found {
        // A reader before this one knows its annotations.
        if w.knows_beside(node, &action.told.file, action.told.line) {
            continue;
        }
        let own = action.annos(vm);
        for a in &own {
            let method = verb_anno(&a.name);
            if method.is_none() && !ROUTES.contains(&a.name.as_str()) {
                continue;
            }
            let reason = "The path of this route is worked out at run time.";
            let (Ok(prefix), Ok(path)) = (&prefix, path_of(vm, a, &action.scope)) else {
                w.need(&action.told.file, a.line, &action.func.name, reason);
                continue;
            };
            // Without any path it is some other annotation of that name.
            if prefix.is_none() && path.is_none() {
                continue;
            }
            let rooted = path.as_deref().is_some_and(|p| p.starts_with('/'));
            if method.is_none() && prefix.is_none() && !rooted {
                continue;
            }
            let own_path = join(
                prefix.as_deref().unwrap_or(""),
                path.as_deref().unwrap_or(""),
            );
            let raw = join(below, &own_path);
            let full = spelled(habits, &raw);
            let mut methods: Vec<String> = method.map(str::to_owned).into_iter().collect();
            if methods.is_empty() {
                let given = a.first_of(&["method", "methods", "httpMethod", "verb"]);
                let mut named = words(vm, given, &action.scope);
                for e in a.values() {
                    named.extend(words(vm, Some(e), &action.scope));
                }
                methods.extend(named.iter().filter_map(|m| verb(m)).map(str::to_owned));
            }
            if methods.is_empty() {
                methods.push("ANY".to_owned());
            }
            let mut reading = signature(w, vm, class, &action, &full);
            (habits.typed)(w, &mut reading, &raw);
            for method in &methods {
                let mut route = method_route(w, node, class, &action, (method, &full));
                route.reading = reading.copy();
                route.login = login_of(vm, &own, &action.scope, true)
                    .or_else(|| login_of(vm, &class.annos, &action.scope, true));
                (habits.state)(w, vm, &action.scope, (&own, &class.annos), &mut route);
                w.route(node, route);
            }
        }
    }
}

/// The path in an annotation, wherever it is written.
fn path_of(vm: &Vm<'_>, a: &Anno, scope: &Scope) -> Result<Option<String>, u32> {
    let named = a.first_of(&["path", "value", "uri", "url", "route", "pattern"]);
    if named.is_none() {
        // `[Route(HttpVerbs.Get, "/x")]`
        for e in a.values() {
            match vm.constant(e, scope) {
                Val::Str(s) if s.starts_with('/') => return Ok(Some(s)),
                val if val.word().is_some_and(|m| verb(&m).is_some()) => {}
                _ => return Ok(texts(vm, Some(e), scope)?.first().cloned()),
            }
        }
    }
    Ok(texts(vm, named, scope)?.first().cloned())
}

/// What the parameters and the declared result of a method say.
fn signature(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    class: &Rc<Class>,
    action: &Action,
    path: &str,
) -> Reading {
    let (_, names) = crate::text::to_openapi_path(path);
    let mut reading = Reading::new();
    for g in action.params(vm) {
        let found = g.annos.iter().find_map(|a| {
            let name = a.name.to_ascii_lowercase();
            let stated = a
                .first_of(&["name", "value"])
                .or_else(|| a.value())
                .and_then(Expr::as_str)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| g.name.clone());
            let has = |w: &str| name.contains(w);
            Some(if has("path") {
                (Some(Place::Path), stated)
            } else if has("query") {
                (Some(Place::Query), stated)
            } else if has("header") {
                (Some(Place::Header), stated)
            } else if has("cookie") {
                (Some(Place::Cookie), stated)
            } else if has("body") {
                (None, stated)
            } else if has("param") {
                let place = if names.contains(&stated) {
                    Place::Path
                } else {
                    Place::Query
                };
                (Some(place), stated)
            } else {
                return None;
            })
        });
        match found {
            Some((Some(place), name)) => {
                add_param(w, &mut reading, place, &name, &g, false);
            }
            Some((None, _)) => add_body(w, &mut reading, &g.ty, &[], !g.is_optional()),
            None if names.contains(&g.name) => {
                add_param(w, &mut reading, Place::Path, &g.name, &g, true);
            }
            // It may be the body, or something the framework hands over.
            None => reading.body_unknown = true,
        }
    }
    answered(w, vm, class, action, reading)
}

/// What a method answers, by its code and its declared result.
fn answered(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    class: &Rc<Class>,
    action: &Action,
    mut reading: Reading,
) -> Reading {
    let returns = unwrap(&action.returns(vm));
    if matches!(
        returns.simple(),
        "Task" | "void" | "Void" | "Unit" | "" | "Object" | "Any"
    ) {
        reading.replies.push(untold(None));
        return reading;
    }
    let style = Style {
        status: 200,
        text: TEXT,
        nothing: None,
        absent: None,
    };
    let (mut reading, _) = run(w, vm, class, action, reading, style);
    // How the framework writes an object is not known, JSON is what they all do.
    for r in &mut reading.replies {
        if r.schema.is_some() && r.mime.is_none() {
            r.mime = Some(JSON.to_owned());
        }
    }
    reading
}

// ---- functions in the cloud ----

/// Azure Functions: the attribute of a parameter says what starts the method.
fn triggers(w: &mut Web<'_>, vm: &Vm<'_>, node: usize, habits: &Habits) {
    for class in vm.prog.all_classes() {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        for func in &class.methods {
            let mut params = func.params.iter().enumerate();
            let found = params.find_map(|(i, p)| Some((i, anno(&p.annos, "HttpTrigger")?.clone())));
            let Some((at, trigger)) = found else { continue };
            let action = Action {
                func: Rc::clone(func),
                told: Rc::clone(func),
                ty: Type::plain(&class.fq),
                scope: scope.clone(),
            };
            triggered(w, vm, (node, habits), &class, &action, (at, &trigger));
        }
    }
}

fn triggered(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    (node, habits): (usize, &Habits),
    class: &Rc<Class>,
    action: &Action,
    (at, trigger): (usize, &Anno),
) {
    let own = action.annos(vm);
    let named = own
        .iter()
        .find(|a| matches!(a.name.as_str(), "Function" | "FunctionName"));
    let name = named
        .and_then(|a| vm.text(a.value()?, &action.scope))
        .unwrap_or_else(|| action.func.name.clone());
    let given = trigger.first_of(&["Route", "route"]);
    let given = given.filter(|e| !matches!(&*e.ex, Ex::Null));
    let route = match texts(vm, given, &action.scope) {
        Ok(list) => list.into_iter().find(|r| !r.is_empty()).unwrap_or(name),
        Err(line) => {
            let reason = "The path of this function is worked out at run time.";
            w.need(&action.func.file, line, &action.func.name, reason);
            return;
        }
    };
    let keys = ["extensions.http.routePrefix", "http.routePrefix"];
    let base = vm.prog.config.first(&action.func.file, &keys);
    let base = base
        .as_deref()
        .unwrap_or("api")
        .trim_matches('/')
        .to_owned();
    let raw = join(&format!("/{base}"), &route);
    let full = spelled(habits, &raw);
    let mut said = words(vm, trigger.first_of(&["methods"]), &action.scope);
    for e in trigger.values() {
        said.extend(words(vm, Some(e), &action.scope));
    }
    let level = words(
        vm,
        trigger.first_of(&["authLevel", "AuthLevel"]),
        &action.scope,
    );
    let open = said
        .iter()
        .chain(&level)
        .any(|l| l.eq_ignore_ascii_case("anonymous"));
    let mut methods: Vec<&str> = said.iter().filter_map(|m| verb(m)).collect();
    if methods.is_empty() {
        methods.push("ANY");
    }
    let (_, names) = crate::text::to_openapi_path(&full);
    let mut reading = Reading::new();
    for (i, g) in action.params(vm).iter().enumerate() {
        let framework = g.ty.simple().starts_with("Http") || g.ty.simple().is_empty();
        if i == at && !framework && g.ty.simple() != "String" && g.ty.simple() != "string" {
            add_body(w, &mut reading, &g.ty, &[], true);
        } else if names.contains(&g.name) {
            add_param(w, &mut reading, Place::Path, &g.name, g, true);
        }
    }
    let mut reading = answered(w, vm, class, action, reading);
    (habits.typed)(w, &mut reading, &raw);
    for method in methods {
        let mut route = method_route(w, node, class, action, (method, &full));
        route.reading = reading.copy();
        if matches!(method, "GET" | "HEAD") {
            route.reading.bodies.clear();
        }
        // Otherwise the caller sends the key of the function.
        route.login =
            (!open).then(|| Login::Need(vec![Scheme::Header("x-functions-key".to_owned())]));
        (habits.state)(w, vm, &action.scope, (&own, &class.annos), &mut route);
        w.route(node, route);
    }
}

// ---- calls ----

/// The method a call such as `get(...)`, `onGet(...)` or `MapGet(...)` stands for.
fn verb_call(name: &str) -> Option<&'static str> {
    verb(name).or_else(|| match text::words(name).as_slice() {
        [first, last] => {
            let first = first.to_ascii_lowercase();
            let adds = matches!(
                first.as_str(),
                "on" | "add" | "map" | "handle" | "route" | "use"
            );
            verb(last).filter(|_| adds)
        }
        _ => None,
    })
}

pub(crate) struct Calls<'a, 'p, 'v> {
    pub w: &'a mut Web<'p>,
    pub vm: &'a Vm<'v>,
    pub scope: Scope,
    node: usize,
    habits: &'a Habits,
    /// Expressions below a group, which were read with its prefix.
    seen: HashSet<*const Ex>,
    /// A known framework is used here, so its reader saw the plain routes.
    tables_only: bool,
}

const GROUPS: &[&str] = &[
    "group",
    "route",
    "path",
    "nest",
    "prefix",
    "scope",
    "mount",
    "namespace",
    "subroute",
    "routes",
];

impl Calls<'_, '_, '_> {
    fn walk(&mut self, stmts: &[Stmt], prefix: &str) {
        visit(stmts, &mut |e| self.one(e, prefix));
    }

    fn expr(&mut self, e: &Expr, prefix: &str) {
        visit_expr(e, &mut |e| self.one(e, prefix));
    }

    fn one(&mut self, e: &Expr, prefix: &str) {
        if !self.seen.insert(Rc::as_ptr(&e.ex)) {
            return;
        }
        match &*e.ex {
            Ex::Call(c) => self.call(e.line, c, prefix),
            // `new Route("GET", "/x", handler)`
            Ex::New(new) if new.ty.simple().ends_with("Route") => {
                self.table(e.line, &new.args, prefix);
            }
            // `routes["GET /x"] = handler`
            Ex::Assign(to, _, handler) => {
                if let Ex::Index(_, at) = &*to.ex {
                    let mut args: Vec<Arg> = at
                        .iter()
                        .map(|e| Arg {
                            name: None,
                            value: e.clone(),
                        })
                        .collect();
                    args.push(Arg {
                        name: None,
                        value: handler.clone(),
                    });
                    self.table(e.line, &args, prefix);
                }
            }
            _ => {}
        }
    }

    pub fn text(&self, e: &Expr) -> Option<String> {
        self.vm.text(e, &self.scope)
    }

    fn call(&mut self, line: u32, c: &Call, prefix: &str) {
        let extra = self.habits.extra;
        if extra(self, line, c, prefix) {
            return;
        }
        match c.name.as_str() {
            "addRoute" | "addHandler" | "register" | "handle" | "route" | "on" | "map" | "add"
            | "Route" | "AddRoute" | "AddHandler" | "Register" | "Handle" | "On" | "Map"
            | "Add" | "WithAction"
                if self.table(line, &c.args, prefix) =>
            {
                return;
            }
            _ => {}
        }
        if self.tables_only {
            return;
        }
        let last = c.args.last().map(|a| &a.value).filter(|_| c.args.len() > 1);
        let Some(last) = last else { return };
        // Asked before any value is worked out: calls inside calls would be
        // worked out again at every level.
        let lower = c.name.to_ascii_lowercase();
        if verb_call(&c.name).is_none() && !GROUPS.contains(&lower.as_str()) {
            return;
        }
        let first = c.arg(0).and_then(|e| self.text(e));
        let path = first.as_deref().filter(|p| p.starts_with('/'));
        let Some(path) = path else {
            let made = c.arg(0).is_some_and(makes_path) && verb_call(&c.name).is_some();
            if made && self.is_handler(last) && !self.is_client(c) {
                let file = Rc::clone(&self.scope.unit.file);
                let reason = "The path of this route is worked out at run time.";
                self.w
                    .need(&file, line, &format!("{}(...)", c.name), reason);
            }
            return;
        };
        if let Some(method) = verb_call(&c.name) {
            if self.is_handler(last) && !self.is_client(c) {
                self.add(line, (method, path), Some(last), prefix);
            }
            return;
        }
        // `group("/x", { ... })`: what is inside starts with this path.
        if let Ex::Lambda(l) = &*last.ex {
            if GROUPS.contains(&lower.as_str()) {
                let below = join(prefix, path);
                self.walk(&l.body, &below);
            }
        }
    }

    /// A method and a path next to each other: `("GET", "/x", handler)`,
    /// `(HttpMethod.GET, "/x")`, `("/x", "GET", handler)` or `"GET /x"`.
    fn table(&mut self, line: u32, args: &[Arg], prefix: &str) -> bool {
        let Some(handler) = args.last().map(|a| &a.value).filter(|_| args.len() > 1) else {
            return false;
        };
        let given: Vec<Option<String>> = args
            .iter()
            .take(3)
            .map(|a| {
                self.text(&a.value)
                    .or_else(|| a.value.tail().map(str::to_ascii_uppercase))
            })
            .collect();
        let upper = |s: &&str| s.chars().all(|c| c.is_ascii_uppercase());
        let words: Vec<&str> = given.iter().flatten().map(String::as_str).collect();
        let both = words.first().and_then(|w| w.split_once(' '));
        let pair = both.or_else(|| {
            let method = words
                .iter()
                .take(2)
                .copied()
                .find(|w| upper(w) && verb(w).is_some())?;
            let path = words.iter().copied().find(|w| w.starts_with('/'))?;
            Some((method, path))
        });
        let Some((method, path)) = pair.filter(|(_, p)| p.starts_with('/')) else {
            return false;
        };
        let Some(method) = verb(method).filter(|_| upper(&method)) else {
            return false;
        };
        self.add(line, (method, path), Some(handler), prefix);
        true
    }

    /// Whether the receiver sends requests instead of answering them.
    fn is_client(&self, c: &Call) -> bool {
        let Some(recv) = &c.recv else { return false };
        let name = recv
            .tail()
            .or_else(|| recv.as_call().map(|c| c.name.as_str()));
        let lower = name.unwrap_or("").to_ascii_lowercase();
        ["client", "mock", "stub", "cache", "request"]
            .iter()
            .any(|w| lower.ends_with(w))
    }

    /// Whether an argument is code that answers requests.
    fn is_handler(&self, e: &Expr) -> bool {
        // A function named without calling it, as C# and F# allow.
        let own = |name: &str| {
            let class = self.scope.class.as_ref();
            let unit = &self.scope.unit;
            let local = |s: &Stmt| matches!(s, Stmt::Func(f) if f.name == name);
            class.is_some_and(|c| c.method(name).is_some() || c.field(name).is_some())
                || unit.funcs.iter().any(|f| f.name == name)
                || unit.stmts.iter().any(local)
        };
        let plain = self.scope.unit.tongue == Tongue::CSharp;
        match &*e.ex {
            Ex::Lambda(_) | Ex::Ref(..) => true,
            Ex::New(n) => {
                let name = n.ty.simple();
                n.body.is_some() || name.ends_with("Handler") || name.ends_with("Controller")
            }
            Ex::Name(name) => own(name),
            Ex::Member(on, name) => {
                let class = on
                    .dotted()
                    .and_then(|n| self.vm.prog.find_class(&n, &self.scope));
                plain && class.is_some_and(|c| c.method(name).is_some() || c.field(name).is_some())
            }
            Ex::Call(c) => self.scope.unit.is_fsharp() && c.recv.is_none() && own(&c.name),
            _ => false,
        }
    }

    pub fn add(
        &mut self,
        line: u32,
        (method, path): (&str, &str),
        handler: Option<&Expr>,
        prefix: &str,
    ) {
        let file = Rc::clone(&self.scope.unit.file);
        // `route("/x", Method.Put) { handle { ... } }` was read by its lines inside.
        let mut last = line;
        if let Some(Ex::Lambda(_)) = handler.map(|h| &*h.ex) {
            handler.into_iter().for_each(|h| {
                visit_expr(h, &mut |e| last = last.max(e.line));
            });
        }
        if (line..=last).any(|at| self.w.knows(&file, at)) {
            return;
        }
        let raw = if path.contains("(?") {
            regex_path(path).unwrap_or_else(|| path.to_owned())
        } else {
            path.to_owned()
        };
        let raw = join(prefix, &raw);
        let path = spelled(self.habits, &raw);
        let frame = Frame::new(self.scope.clone(), Vec::new());
        let mut op = self.w.op(self.node, method, &path, &frame, line);
        op.handler = handler
            .and_then(|h| match &*h.ex {
                Ex::Ref(Some(on), name) => Some(format!("{}.{name}", on.tail().unwrap_or("this"))),
                Ex::Ref(None, name) | Ex::Name(name) => Some(name.clone()),
                Ex::New(n) => Some(n.ty.simple().to_owned()),
                _ => None,
            })
            .unwrap_or_default();
        let mut reading = Reading::new();
        reading.body_unknown = !matches!(method, "GET" | "HEAD" | "DELETE");
        reading.replies.push(untold(None));
        (self.habits.typed)(self.w, &mut reading, &raw);
        let route = Route {
            op,
            reading,
            ..Route::default()
        };
        self.w.route(self.node, route);
    }
}

/// Whether a text put together at run time looks like a path.
fn makes_path(e: &Expr) -> bool {
    let mut first: Option<bool> = None;
    if matches!(&*e.ex, Ex::Str(_) | Ex::Infix(..)) {
        visit_expr(e, &mut |e| {
            let Ex::Str(pieces) = &*e.ex else { return };
            for piece in pieces {
                if let Piece::Text(t) = piece {
                    if !t.is_empty() && first.is_none() {
                        first = Some(t.starts_with('/'));
                    }
                }
            }
        });
    }
    first == Some(true)
}
