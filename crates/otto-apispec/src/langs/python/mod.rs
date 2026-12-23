//! Python: FastAPI, Starlette, Flask with its extensions, Django with REST
//! framework and Ninja, aiohttp, Tornado, Sanic, Falcon, Bottle, Litestar,
//! Pyramid, and any other library with routes of the usual form.
//!
//! The reader runs the modules of a repository with values that may be unknown.
//! Applications and routers build a graph; Django's URL lists, view sets and
//! Pyramid's named routes are added to it once everything is loaded. Afterwards
//! every handler is followed once per route.

mod around;
mod colander;
mod columns;
mod converters;
mod django;
mod drf;
mod dto;
mod eval;
mod forms;
mod hosts;
mod interp;
pub(super) mod lines;
mod litestar;
mod login;
mod marks;
mod models;
mod ninja;
mod ops;
mod params;
mod paths;
mod project;
mod pyramid;
mod replies;
mod request;
mod routers;
mod stores;
mod traversal;
#[cfg(test)]
mod django_cases;
#[cfg(test)]
mod tests;
mod types;
mod versions;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::script::graph::{flatten, Entry};
use super::script::value::{Func, Val};
use super::script::{on_large_stack, Sources};
use super::{Found, LanguageReader, RepoFiles};
use crate::ast::Nd;
use crate::model::Op;
use interp::{Given, Py};
use project::{Module, Project};
use routers::{method_list, verb};

pub(crate) struct PythonReader;

/// Words in files that may register routes. Everything they import is loaded
/// with them.
const HINTS: &[&str] = &[
    "flask", "quart", "fastapi", "starlette", "django", "rest_framework", "aiohttp", "tornado",
    "sanic", "falcon", "bottle", "litestar", "starlite", "ninja", "pyramid", "cornice",
    "apiflask", "urlpatterns", ".route(", ".add_route(", ".add_url_rule(", ".include_router(",
    "@get(", "@post(", "@route(", "robyn", "blacksheep", "responder", "microdot", "emmett",
];

/// Names of what an application is made with.
const APPS: &[&str] = &[
    "Application", "FastAPI", "Flask", "Quart", "APIFlask", "OpenAPI", "Starlette", "Sanic",
    "Litestar", "Starlite", "Bottle", "Configurator", "NinjaAPI", "RouterApplication",
];

/// Things whose methods are named like those of HTTP and that make requests.
const CLIENTS: &[&str] = &[
    "requests", "client", "session", "httpx", "http", "_client", "_session", "test_client", "cache",
    "redis", "db", "s", "response", "resp", "params", "headers", "data", "config", "environ",
    "kwargs", "args", "query", "cookies", "form", "json", "conn", "queue", "self", "api_client",
];

impl LanguageReader for PythonReader {
    fn name(&self) -> &'static str {
        "Python"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["py"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut wanted = repo.sources(&["py"]);
        wanted.extend(repo.paths().filter(|rel| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            let more = rel.contains("requirements") && rel.ends_with(".txt");
            versions::NAMING.contains(&name) && !name.ends_with(".py") || more
        }));
        let sources = Sources::load(repo, &wanted);
        let cancel = repo.cancel_flag();
        on_large_stack(move || read_sources(sources, cancel))
    }
}

pub(crate) fn read_sources(mut sources: Sources, cancel: Arc<AtomicBool>) -> Found {
    Py::own_models(&mut sources.texts);
    let py = Py::new(Project::new(sources), cancel);
    py.django_start();
    let loaded = load_all(&py);
    run_rest(&py, &loaded);
    django_rest(&py, &loaded);
    py.pyramid_finish();
    let routers = py.routers.borrow().clone();
    for router in routers.iter().filter(|r| r.framework == "drf") {
        py.drf_finish(router);
    }

    let mut ops = applications(&py);
    py.merge_views(&mut ops);
    let known = handlers_of(&py);
    unmounted(&py);
    ops.extend(tables(&py, &loaded, &known));
    unread(&py, &loaded);
    finish(py, ops)
}

fn finish(py: Py, mut ops: Vec<Op>) -> Found {
    py.join_sides(&mut ops);
    let mut seen = HashSet::new();
    let ops: Vec<Op> = ops
        .into_iter()
        .filter(|op| {
            seen.insert((
                op.method.clone(),
                op.path.clone(),
                op.host.clone(),
                op.patterns.clone(),
                op.file.clone(),
                op.line,
            ))
        })
        .collect();
    let places: HashSet<(&str, u32)> = ops.iter().map(|o| (o.file.as_str(), o.line)).collect();
    let mut needs = py.needs.take();
    let mut settled = py.known_places();
    settled.extend(py.sockets().into_iter().map(|(_, place)| place));
    needs.retain(|n| !places.contains(&(n.file.as_str(), n.line)));
    let mut notes: Vec<String> = py.notes.take().into_iter().collect();
    let truncated = py.stopped.get();
    if truncated {
        notes.push("The code runs longer than the reader follows it.".to_owned());
    }
    Found {
        ops,
        components: py.components.take(),
        needs_look: needs,
        notes,
        truncated,
        settled,
    }
}

/// Load every module that may have to do with routes.
fn load_all(py: &Py) -> Vec<Rc<Module>> {
    let wanted: Vec<String> = py
        .project
        .sources
        .texts
        .iter()
        .filter(|(rel, text)| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            if !rel.ends_with(".py") || rel.starts_with('%') {
                return false;
            }
            let aside = rel.contains("/migrations/")
                || matches!(name, "setup.py" | "conftest.py" | "manage.py" | "noxfile.py" | "fabfile.py");
            !aside && HINTS.iter().any(|h| text.contains(h))
        })
        .map(|(rel, _)| rel.clone())
        .collect();
    for rel in &wanted {
        py.load(rel);
    }
    // Loading brought in others.
    let modules = py.modules.borrow().clone();
    modules.into_iter().filter(|m| m.started.get()).collect()
}

/// URL lists that no settings and no other list lead to.
fn django_rest(py: &Py, modules: &[Rc<Module>]) {
    let settings = py.shared.borrow().contains_key("django:settings");
    for module in modules {
        let Some(list) = module.scope.get("urlpatterns") else {
            continue;
        };
        let used = py.shared.borrow().contains_key(&format!("django:used:{}", module.id));
        if used || list.items().is_empty() {
            continue;
        }
        if settings {
            py.look_at(
                &module.rel,
                1,
                "urlpatterns",
                "No URL configuration includes this list, so its full paths are not known.",
            );
        } else {
            py.django_root(module.id);
        }
    }
}

// ----- Code nobody called -----

/// The words of a call: what it is called on, and its name.
fn callee(call: &Nd) -> Option<(String, String)> {
    let of = call.field("function")?;
    if of.is("attribute") {
        return Some((of.field_text("object"), of.field_text("attribute")));
    }
    of.is("identifier").then(|| (String::new(), of.text().to_owned()))
}

/// Whether a call has the form of a route, by its text alone.
fn route_shape(call: &Nd) -> bool {
    let Some((object, name)) = callee(call) else {
        return false;
    };
    let last = object.rsplit('.').next().unwrap_or(&object);
    let args = call.field("arguments").map(|a| a.kids()).unwrap_or_default();
    let path = args.first().is_some_and(|a| {
        a.is("string") && {
            let text = a.text().trim_start_matches(['r', 'f', 'b', 'u']).trim_matches(['"', '\'']);
            text.starts_with('/') || text.is_empty()
        }
    });
    // @app.get("/x"), app.get("/x")(show)
    let on_top = call.parent().is_some_and(|p| {
        p.is("decorator") || p.is("call") && p.field("function").is_some_and(|f| f.id() == call.id())
    });
    if object.is_empty() {
        return on_top && path && (verb(&name).is_some() || name == "route");
    }
    if verb(&name).is_some() {
        return path && (on_top || args.len() > 1 && !CLIENTS.contains(&last) && holds_handler(&args));
    }
    match name.as_str() {
        "route" | "api_route" => path && (on_top || args.len() > 1),
        "add_url_rule" | "add_api_route" | "add_resource" | "add_get" | "add_post" | "add_put"
        | "add_patch" | "add_delete" | "add_view" => args.len() > 1,
        "add_route" => args.len() > 1,
        _ => false,
    }
}

/// client.get('/x', headers=...) has no function among its arguments.
fn holds_handler(args: &[Nd]) -> bool {
    args.iter()
        .skip(1)
        .any(|a| matches!(a.kind(), "identifier" | "attribute" | "lambda"))
}

fn makes_app(call: &Nd) -> bool {
    callee(call).is_some_and(|(_, name)| APPS.contains(&name.as_str()))
}

fn is_reached(py: &Py, call: &Nd) -> bool {
    let reached = py.reached.borrow();
    reached.contains(&call.id())
        || call
            .parent()
            .is_some_and(|p| matches!(p.kind(), "decorator" | "call") && reached.contains(&p.id()))
}

/// Run functions that hold routes and that nothing called.
fn run_rest(py: &Py, modules: &[Rc<Module>]) {
    // What makes the application goes first: it calls the others.
    for apps in [true, false] {
        for module in modules {
            for call in module.root.all("call") {
                let wanted = if apps { makes_app(&call) } else { route_shape(&call) };
                if !wanted || !apps && is_reached(py, &call) {
                    continue;
                }
                let mut outer: Option<Nd> = None;
                let mut at = call.parent();
                while let Some(nd) = at {
                    if nd.is("function_definition") {
                        outer = Some(nd.clone());
                    }
                    at = nd.parent();
                }
                let Some(outer) = outer else { continue };
                if py.ran.borrow().contains(&outer.id()) {
                    continue;
                }
                run(py, module, &outer);
            }
        }
    }
}

fn run(py: &Py, module: &Rc<Module>, outer: &Nd) {
    let name = outer.field_text("name");
    let class = {
        let classes = py.classes.borrow();
        classes
            .iter()
            .find(|c| c.methods.borrow().iter().any(|(_, f)| f.nd.id() == outer.id()))
            .cloned()
    };
    if let Some(class) = class {
        let owner = py.stand_in(&class);
        if name != "__init__" {
            py.call_method(&owner, &name, Given::default(), None);
        }
        return;
    }
    let func = match module.scope.get(&name) {
        Some(Val::Func(func)) if func.nd.id() == outer.id() => func,
        _ => Rc::new(Func {
            name,
            nd: outer.clone(),
            scope: Rc::clone(&module.scope),
            this: None,
            owner: None,
            module: module.id,
            decorators: Vec::new(),
            props: RefCell::new(Vec::new()),
        }),
    };
    py.call_func(&func, Given::default(), None, None);
}

// ----- What was registered -----

fn applications(py: &Py) -> Vec<Op> {
    py.start_apps();
    let routers = py.routers.borrow().clone();
    let roots: Vec<_> = routers
        .into_iter()
        .filter(|r| r.is_app && !r.data.borrow().mounted)
        .collect();
    py.learn_stores(&roots);
    let mut out = Vec::new();
    for router in &roots {
        out.extend(py.routes_of(router));
    }
    out
}

/// Routes on routers that no application uses.
fn unmounted(py: &Py) {
    let routers = py.routers.borrow().clone();
    let mut used: HashSet<usize> = HashSet::new();
    for router in &routers {
        if router.is_app && !router.data.borrow().mounted {
            for flat in flatten(router, &ops::rules_of(router.framework)) {
                used.extend(flat.chain.iter().map(|r| r.id));
            }
        }
    }
    for router in &routers {
        if used.contains(&router.id) || router.is_app && !router.data.borrow().mounted {
            continue;
        }
        let entries = router.data.borrow().entries.clone();
        for entry in entries {
            if let Entry::Route(route) = entry {
                let path = match &route.path {
                    Ok(path) | Err(path) => path.clone(),
                };
                py.look_at(
                    &route.file,
                    route.line,
                    &format!("{} {path}", route.methods.join(",")),
                    "No application that uses this router was found, so its full path is not known.",
                );
            }
        }
    }
}

/// Calls that look like routes and never ran, and libraries that find their
/// handlers in a way that is not followed.
fn unread(py: &Py, modules: &[Rc<Module>]) {
    for module in modules {
        for call in module.root.all("call") {
            let Some((object, name)) = callee(&call) else {
                continue;
            };
            if name == "add_api" && call.text().contains(".y") {
                py.look(&call, "The routes are in the OpenAPI file named here.");
                continue;
            }
            if is_reached(py, &call) || !route_shape(&call) {
                continue;
            }
            // What a handler calls is no registration.
            if name == "add_view" && !object.contains("config") {
                continue;
            }
            py.look(&call, "The code around this route could not be followed.");
        }
        for dec in module.root.all("decorator") {
            if dec.text().contains("cherrypy.expose") {
                py.look(&dec, "CherryPy makes the path from the place of the object, which is not read.");
            }
        }
    }
}

// ----- Tables of routes -----

fn mark_handler(val: &Val, out: &mut HashSet<(usize, u32)>, depth: u32) {
    match val {
        Val::Func(func) => {
            out.insert(func.nd.id());
        }
        Val::Class(class) => {
            out.insert(class.nd.id());
        }
        Val::Inst(inst) => {
            out.insert(inst.class.nd.id());
        }
        Val::Map(_) if depth < 4 => {
            for (_, inner) in val.entries() {
                mark_handler(&inner, out, depth + 1);
            }
        }
        Val::Sym(_) if depth < 4 => {
            if let Some((_, args, _)) = val.as_call() {
                for arg in args {
                    mark_handler(arg, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// The functions and classes that handle registered routes already.
fn handlers_of(py: &Py) -> HashSet<(usize, u32)> {
    let mut out = HashSet::new();
    for router in py.routers.borrow().iter() {
        for entry in &router.data.borrow().entries {
            if let Entry::Route(route) = entry {
                for val in &route.handlers {
                    mark_handler(val, &mut out, 0);
                }
            }
        }
    }
    // Sockets are known too, they are only no operations.
    for (val, _) in py.sockets() {
        mark_handler(&val, &mut out, 0);
    }
    out
}

/// Lists such as [('GET', '/x', handler)] and [{'path': '/x', 'handler': f}]
/// that some library outside the repository reads.
fn tables(py: &Py, modules: &[Rc<Module>], known: &HashSet<(usize, u32)>) -> Vec<Op> {
    let mut out = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for module in modules {
        let mut vals: Vec<(String, Val)> = module
            .scope
            .vars
            .borrow()
            .iter()
            .map(|(name, val)| (name.clone(), val.clone()))
            .collect();
        vals.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, val) in vals {
            let Val::List(items) = &val else { continue };
            if name == "urlpatterns" || !seen.insert(val.address()) {
                continue;
            }
            let items = items.borrow().clone();
            for item in &items {
                out.extend(table_entry(py, module, item, known));
            }
        }
    }
    out.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    out
}

fn table_entry(py: &Py, module: &Rc<Module>, item: &Val, known: &HashSet<(usize, u32)>) -> Vec<Op> {
    let (path, handler, methods) = match item {
        Val::Map(_) => {
            let first = |keys: &[&str]| keys.iter().find_map(|k| item.entry(k));
            (
                first(&["path", "url", "route", "rule", "pattern"]).and_then(|p| p.as_str()),
                first(&["handler", "view", "view_func", "controller", "endpoint", "callback", "func"]),
                first(&["method", "methods", "verb"]).map(|m| method_list(&m)),
            )
        }
        Val::List(parts) => {
            let parts = parts.borrow();
            let path = parts.iter().filter_map(Val::as_str).find(|t| t.starts_with('/'));
            let methods: Vec<String> = parts
                .iter()
                .filter(|p| p.as_str().is_none_or(|t| !t.starts_with('/')))
                .filter(|p| matches!(p, Val::Str(_) | Val::List(_)))
                .flat_map(method_list)
                .filter(|m| verb(m).is_some())
                .collect();
            (
                path,
                parts.iter().find(|p| p.is_callable()).cloned(),
                (!methods.is_empty()).then_some(methods),
            )
        }
        _ => return Vec::new(),
    };
    let (Some(path), Some(handler)) = (path, handler) else {
        return Vec::new();
    };
    if !path.starts_with('/') || !handler.is_callable() {
        return Vec::new();
    }
    let methods = match (&handler, methods) {
        (_, Some(list)) if !list.is_empty() => list,
        (Val::Class(class), _) => py.verbs_of(class).into_iter().map(|(m, _)| m).collect(),
        _ => return Vec::new(),
    };
    let mut names = HashSet::new();
    mark_handler(&handler, &mut names, 0);
    if methods.is_empty() || names.iter().any(|n| known.contains(n)) {
        return Vec::new();
    }
    let place = item
        .place()
        .unwrap_or_else(|| (module.rel.clone(), line_with(py, &module.rel, &path)));
    let router = py.new_router("generic", true, Ok(String::new()), None, None);
    py.put_route(&router, methods, Ok(path), handler, None, place, true);
    py.table_op(&router)
}

/// The line a path is written on.
fn line_with(py: &Py, rel: &str, path: &str) -> u32 {
    let text = py.project.sources.text(rel).unwrap_or_default();
    let quoted = [format!("'{path}'"), format!("\"{path}\"")];
    text.lines()
        .position(|l| quoted.iter().any(|q| l.contains(q)))
        .and_then(|at| u32::try_from(at + 1).ok())
        .unwrap_or(1)
}
