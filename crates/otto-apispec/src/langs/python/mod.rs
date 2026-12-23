//! Python: FastAPI, Starlette, Flask with its extensions, Django with REST
//! framework and Ninja, aiohttp, Tornado, Sanic, Falcon, Bottle, Litestar,
//! Pyramid, and any other library with routes of the usual form.
//!
//! The reader runs the modules of a repository with values that may be unknown.
//! Applications and routers build a graph; Django's URL lists, view sets and
//! Pyramid's named routes are added to it once everything is loaded. Afterwards
//! every handler is followed once per route.

mod around;
#[cfg(test)]
mod cases;
mod colander;
mod columns;
mod config;
mod converters;
mod directives;
mod django;
#[cfg(test)]
mod django_cases;
#[cfg(test)]
mod django_shapes;
mod drf;
mod dto;
mod eval;
mod extensions;
mod files;
mod forms;
#[cfg(test)]
mod found_cases;
mod hooks;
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
mod patterns;
mod project;
mod pyramid;
#[cfg(test)]
mod pyramid_shapes;
mod replies;
mod request;
mod routers;
mod settings;
mod stores;
#[cfg(test)]
mod tests;
mod traversal;
mod types;
mod versions;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::script::graph::{flatten, roots, told_again, Entry};
use super::script::silent::{silent, PYTHON};
use super::script::value::{Func, Val};
use super::script::{on_large_stack, unanswered, without_dead_ends, Sources};
use super::{Found, LanguageReader, RepoFiles};
use crate::ast::Nd;
use crate::model::Op;
use interp::{Given, Py};
use project::{Module, Project, Target};
use routers::{method_list, verb};

pub(crate) struct PythonReader;

/// Words in files that may register routes. Everything they import is loaded
/// with them.
const HINTS: &[&str] = &[
    "flask",
    "quart",
    "fastapi",
    "starlette",
    "django",
    "rest_framework",
    "aiohttp",
    "tornado",
    "sanic",
    "falcon",
    "bottle",
    "litestar",
    "starlite",
    "ninja",
    "pyramid",
    "cornice",
    "apiflask",
    "urlpatterns",
    ".route(",
    ".add_route(",
    ".add_url_rule(",
    ".include_router(",
    "@get(",
    "@post(",
    "@route(",
    "robyn",
    "blacksheep",
    "responder",
    "microdot",
    "emmett",
];

/// Names of what an application is made with.
const APPS: &[&str] = &[
    "Application",
    "FastAPI",
    "Flask",
    "Quart",
    "APIFlask",
    "OpenAPI",
    "Starlette",
    "Sanic",
    "Litestar",
    "Starlite",
    "Bottle",
    "Configurator",
    "NinjaAPI",
    "RouterApplication",
];

/// Things whose methods are named like those of HTTP and that make requests.
const CLIENTS: &[&str] = &[
    "requests",
    "client",
    "session",
    "httpx",
    "http",
    "_client",
    "_session",
    "test_client",
    "cache",
    "redis",
    "db",
    "s",
    "response",
    "resp",
    "params",
    "headers",
    "data",
    "config",
    "environ",
    "kwargs",
    "args",
    "query",
    "cookies",
    "form",
    "json",
    "conn",
    "queue",
    "self",
    "api_client",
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
            versions::NAMING.contains(&name) && !name.ends_with(".py")
                || more
                || super::script::settings::is_env_file(rel)
                || settings::is_ini(rel)
        }));
        let mut sources = Sources::load(repo, &wanted);
        super::script::aside::bring_in(
            repo,
            &mut sources,
            &["py"],
            "/__init__",
            super::script::aside::named_py,
        );
        // A scan of the package takes every module of it, whatever its name.
        if sources
            .texts
            .values()
            .any(|t| t.contains(".scan(") && t.contains("onfig"))
        {
            let inside = |rel: &str| {
                let mut dir = crate::langs::script::dir_of(rel);
                let mut packages = 0;
                while repo.contains(&format!("{dir}/__init__.py")) {
                    packages += 1;
                    dir = crate::langs::script::dir_of(dir);
                }
                packages > 1
                    && !rel
                        .split('/')
                        .any(|p| p.contains("test") || p == "node_modules")
            };
            let more: Vec<&str> = repo
                .paths()
                .filter(|rel| {
                    rel.ends_with(".py") && !sources.texts.contains_key(*rel) && inside(rel)
                })
                .collect();
            sources.texts.extend(Sources::load(repo, &more).texts);
        }
        let cancel = repo.cancel_flag();
        on_large_stack(move || read_sources(sources, cancel))
    }
}

pub(crate) fn read_sources(mut sources: Sources, cancel: Arc<AtomicBool>) -> Found {
    Py::own_models(&mut sources.texts);
    let py = Py::new(Project::new(sources), cancel);
    py.django_start();
    let loaded = load_all(&py);
    py.pyramid_mains(&loaded);
    run_rest(&py, &loaded);
    py.complete.set(true);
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
    let kept = unread(&py, &loaded, &known);
    finish(py, ops, kept)
}

fn finish(py: Py, mut ops: Vec<Op>, kept: Vec<(String, u32)>) -> Found {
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
    let mut needs = py.needs.take();
    let mut settled = py.known_places();
    settled.extend(kept);
    settled.extend(py.sockets().into_iter().map(|(_, place)| place));
    unanswered(&mut needs, &ops);
    let mut notes: Vec<String> = py.notes.take().into_iter().collect();
    let truncated = cut_short(&py, &needs, &mut notes);
    let told: Vec<&str> = ops
        .iter()
        .map(|o| o.file.as_str())
        .chain(needs.iter().map(|n| n.file.as_str()))
        .chain(settled.iter().map(|(rel, _)| rel.as_str()))
        .collect();
    let quiet = silent(&py.project.sources, PYTHON, true, &told);
    needs.extend(quiet);
    let ops = without_dead_ends(ops, &mut notes, &mut settled);
    Found {
        ops,
        components: py.components.take(),
        needs_look: needs,
        notes,
        truncated,
        settled,
    }
}

/// Whether code that may hold routes ran for longer than it is followed. Every
/// place where that happened is said.
fn cut_short(py: &Py, needs: &[crate::NeedsLook], notes: &mut Vec<String>) -> bool {
    let places = py.stopped.take();
    if places.is_empty() {
        return false;
    }
    notes.push(crate::langs::script::fuel::told(&places));
    let reached = py.reached.borrow();
    let modules = py.modules.borrow();
    places.iter().any(|(rel, _)| {
        needs.iter().any(|n| n.file == *rel)
            || reached
                .iter()
                .any(|(id, _)| modules.get(*id).is_some_and(|m| m.rel == *rel))
    })
}

/// Load every module that may have to do with routes.
/// Files that import one of these: Service().run() may stand in a file that
/// names no library at all.
fn starters(py: &Py, wanted: &[String]) -> Vec<String> {
    let mut servers: HashSet<String> = wanted.iter().cloned().collect();
    let rest: Vec<(&String, Vec<(usize, String)>)> = py
        .project
        .sources
        .texts
        .iter()
        .filter(|(rel, _)| {
            let name = rel.rsplit('/').next().unwrap_or(rel);
            rel.ends_with(".py")
                && !rel.starts_with('%')
                && !rel.contains("/migrations/")
                && !matches!(
                    name,
                    "setup.py" | "conftest.py" | "manage.py" | "noxfile.py" | "fabfile.py"
                )
                && !servers.contains(*rel)
        })
        .map(|(rel, text)| (rel, sources_named(text)))
        .collect();
    let mut out: Vec<String> = Vec::new();
    // Each round goes one import further out.
    for _ in 0..4 {
        let found: Vec<String> = rest
            .iter()
            .filter(|(rel, _)| !servers.contains(*rel))
            .filter(|(rel, named)| {
                named.iter().any(|(level, dotted)| {
                    matches!(py.project.resolve(dotted, *level, rel), Target::File(f) if servers.contains(&f))
                })
            })
            .map(|(rel, _)| (*rel).clone())
            .collect();
        if found.is_empty() {
            break;
        }
        servers.extend(found.iter().cloned());
        out.extend(found);
    }
    out
}

/// What a text imports: the dots in front and the dotted name, for the module
/// and for each name taken from it.
fn sources_named(text: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let mut add = |name: &str| {
            let plain = name.trim_start_matches('.');
            out.push((name.len() - plain.len(), plain.to_owned()));
        };
        if let Some(rest) = line.strip_prefix("from ") {
            let Some((module, names)) = rest.split_once(" import ") else {
                continue;
            };
            let module = module.trim();
            add(module);
            for name in names.trim_matches(['(', ')', ' ']).split(',') {
                let name = name.split_whitespace().next().unwrap_or("");
                if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                    add(&format!(
                        "{module}{}{name}",
                        if module.ends_with('.') { "" } else { "." }
                    ));
                }
            }
        } else if let Some(rest) = line.strip_prefix("import ") {
            for name in rest.split(',') {
                add(name.split_whitespace().next().unwrap_or(""));
            }
        }
    }
    out
}

/// The application and its route modules may import each other, and then it
/// matters where the program starts: at the file that runs the application, or
/// else at the one that makes it.
fn start_rank(text: &str) -> u8 {
    const RUNS: &[&str] = &["app.run(", "uvicorn.run(", "run_app(", "hypercorn"];
    const MAKES: &[&str] = &[
        "FastAPI(",
        "Flask(",
        "Quart(",
        "Sanic(",
        "Starlette(",
        "Litestar(",
        "Bottle(",
        "falcon.App(",
        "falcon.asgi.App(",
        "falcon.API(",
        "web.Application(",
    ];
    if RUNS.iter().any(|w| text.contains(w)) {
        0
    } else if MAKES.iter().any(|w| text.contains(w)) {
        1
    } else {
        2
    }
}

fn load_all(py: &Py) -> Vec<Rc<Module>> {
    let mut wanted: Vec<String> = py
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
                || matches!(
                    name,
                    "setup.py" | "conftest.py" | "manage.py" | "noxfile.py" | "fabfile.py"
                );
            !aside && py.project.carried(rel).is_none() && HINTS.iter().any(|h| text.contains(h))
        })
        .map(|(rel, _)| rel.clone())
        .collect();
    let more = starters(py, &wanted);
    wanted.extend(more);
    wanted.sort_by_cached_key(|rel| {
        let text = py.project.sources.texts.get(rel);
        (text.map_or(2, |t| start_rank(t)), rel.clone())
    });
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
        let used = py
            .shared
            .borrow()
            .contains_key(&format!("django:used:{}", module.id));
        // A table of Tornado may have the same name: every line is a tuple.
        let table = list.items().iter().all(|i| matches!(i, Val::List(_)));
        if used || table {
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
    of.is("identifier")
        .then(|| (String::new(), of.text().to_owned()))
}

/// Whether a call has the form of a route, by its text alone.
fn route_shape(call: &Nd) -> bool {
    let Some((object, name)) = callee(call) else {
        return false;
    };
    let last = object.rsplit('.').next().unwrap_or(&object);
    let args = call
        .field("arguments")
        .map(|a| a.kids())
        .unwrap_or_default();
    let path = args.first().is_some_and(|a| {
        a.is("string") && {
            let text = a
                .text()
                .trim_start_matches(['r', 'f', 'b', 'u'])
                .trim_matches(['"', '\'']);
            text.starts_with('/') || text.is_empty()
        }
    });
    // @app.get("/x"), app.get("/x")(show)
    let on_top = call.parent().is_some_and(|p| {
        p.is("decorator")
            || p.is("call") && p.field("function").is_some_and(|f| f.id() == call.id())
    });
    if object.is_empty() {
        return on_top && path && (verb(&name).is_some() || name == "route");
    }
    if verb(&name).is_some() {
        return path
            && (on_top || args.len() > 1 && !CLIENTS.contains(&last) && holds_handler(&args));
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

fn makes_app(call: &Nd, own: &HashSet<String>) -> bool {
    callee(call).is_some_and(|(_, name)| APPS.contains(&name.as_str()) || own.contains(&name))
}

/// Classes of the repository that are an application of a framework.
fn own_apps(modules: &[Rc<Module>]) -> HashSet<String> {
    const FRAMEWORKS: &[&str] = &[
        "tornado",
        "aiohttp",
        "flask",
        "quart",
        "fastapi",
        "starlette",
        "sanic",
        "litestar",
        "bottle",
        "ninja",
    ];
    let mut out: HashSet<String> = HashSet::new();
    for _ in 0..3 {
        let before = out.len();
        for module in modules {
            let text = module.root.text();
            for class in module.root.all("class_definition") {
                let above = class
                    .field("superclasses")
                    .map(|s| s.kids())
                    .unwrap_or_default();
                let is_app = above.iter().any(|base| {
                    let name = base.text().rsplit('.').next().unwrap_or("").to_owned();
                    // Other libraries have an Application as well.
                    out.contains(&name)
                        || APPS.contains(&name.as_str())
                            && FRAMEWORKS.iter().any(|f| text.contains(f))
                });
                if is_app {
                    out.insert(class.field_text("name"));
                }
            }
        }
        if out.len() == before {
            break;
        }
    }
    out
}

/// Functions of the repository that add a route for whoever calls them, such as
/// register_view(blueprint, ["/logout"], view).
fn helpers(modules: &[Rc<Module>]) -> HashSet<String> {
    let mut names: HashSet<String> = HashSet::new();
    // A helper may be used by another one.
    for _ in 0..3 {
        let before = names.len();
        for module in modules {
            for call in module.root.all("call") {
                let Some((_, name)) = callee(&call) else {
                    continue;
                };
                let adds = matches!(
                    name.as_str(),
                    "add_url_rule" | "add_api_route" | "add_route" | "add_resource" | "add_view"
                ) || names.contains(&name);
                let mut at = call.parent();
                while let Some(nd) = at.filter(|_| adds) {
                    if nd.is("function_definition") {
                        // The path comes from outside.
                        let own = nd.field_text("name");
                        let given = nd.field("parameters").map(|p| p.kids().len()).unwrap_or(0) > 1;
                        if given && !own.starts_with("__") {
                            names.insert(own);
                        }
                        break;
                    }
                    at = nd.parent();
                }
            }
        }
        if names.len() == before {
            break;
        }
    }
    names
}

/// Whether a call hands a path to one of these helpers.
fn helped(call: &Nd, helpers: &HashSet<String>) -> bool {
    callee(call).is_some_and(|(_, name)| helpers.contains(&name))
        && call.field("arguments").is_some_and(|list| {
            list.all("string").iter().any(|s| {
                s.text()
                    .trim_start_matches(['r', 'f', 'b', 'u'])
                    .trim_matches(['"', '\''])
                    .starts_with('/')
            })
        })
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
    let helpers = helpers(modules);
    let own = own_apps(modules);
    // What makes the application goes first: it calls the others.
    for apps in [true, false] {
        if !apps {
            for (module, outer) in starts(py, modules) {
                if !py.ran.borrow().contains(&outer.id()) {
                    run(py, &module, &outer);
                }
            }
        }
        for module in modules {
            for call in module.root.all("call") {
                let wanted = if apps {
                    makes_app(&call, &own)
                } else {
                    route_shape(&call) || helped(&call, &helpers)
                };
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

/// The function around a place, and the one outside of all.
fn around(at: &Nd) -> Option<(Nd, Nd)> {
    let mut found: Option<(Nd, Nd)> = None;
    let mut up = at.parent();
    while let Some(nd) = up {
        if nd.is("function_definition") {
            found = Some((found.map_or_else(|| nd.clone(), |f| f.0), nd.clone()));
        }
        up = nd.parent();
    }
    found
}

/// Where the code begins that leads to routes nobody registered so far: from
/// the function with the route to those that call it, up to the ones that
/// nothing in the repository calls.
fn starts(py: &Py, modules: &[Rc<Module>]) -> Vec<(Rc<Module>, Nd)> {
    let mut wanted: HashSet<String> = HashSet::new();
    let mut callers: HashMap<String, Vec<(Rc<Module>, Nd, String)>> = HashMap::new();
    // A class is called by its own name.
    let name_of = |func: &Nd| {
        let name = func.field_text("name");
        let class = || {
            let mut up = func.parent();
            while let Some(nd) = up {
                if nd.is("class_definition") {
                    return Some(nd.field_text("name"));
                }
                up = nd.parent();
            }
            None
        };
        if name == "__init__" {
            class().unwrap_or(name)
        } else {
            name
        }
    };
    for module in modules {
        for call in module.root.all("call") {
            let Some((inner, outer)) = around(&call) else {
                continue;
            };
            if route_shape(&call) && !is_reached(py, &call) {
                wanted.insert(name_of(&inner));
            }
            if let Some((_, name)) = callee(&call) {
                let from = name_of(&inner);
                callers
                    .entry(name)
                    .or_default()
                    .push((Rc::clone(module), outer, from));
            }
        }
    }
    let mut out: Vec<(Rc<Module>, Nd)> = Vec::new();
    let mut seen: HashSet<String> = wanted.clone();
    let mut next: Vec<String> = wanted.into_iter().collect();
    next.sort();
    for _ in 0..8 {
        let mut above = Vec::new();
        for name in &next {
            for (module, outer, from) in callers.get(name).into_iter().flatten() {
                let first = seen.insert(from.clone());
                if first {
                    above.push(from.clone());
                }
                let top = !callers.contains_key(from) && !from.starts_with("test");
                if first && top && out.len() < 40 {
                    out.push((Rc::clone(module), outer.clone()));
                }
            }
        }
        if above.is_empty() {
            break;
        }
        next = above;
    }
    out
}

fn run(py: &Py, module: &Rc<Module>, outer: &Nd) {
    let name = outer.field_text("name");
    let class = {
        let classes = py.classes.borrow();
        classes
            .iter()
            .find(|c| {
                c.methods
                    .borrow()
                    .iter()
                    .any(|(_, f)| f.nd.id() == outer.id())
            })
            .cloned()
    };
    if let Some(class) = class {
        let owner = py.stand_in(&class);
        if name != "__init__" {
            py.entry(outer, || {
                py.call_method(&owner, &name, Given::default(), None)
            });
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
    py.entry(outer, || py.call_func(&func, Given::default(), None, None));
}

// ----- What was registered -----

fn applications(py: &Py) -> Vec<Op> {
    py.start_apps();
    let routers = py.routers.borrow().clone();
    let roots = roots(&routers);
    let all = match py.learn_stores(&roots) {
        Some(all) => all,
        None => roots.iter().map(|r| py.routes_of(r)).collect(),
    };
    let mut out = Vec::new();
    let mut loose = Vec::new();
    for (router, found) in roots.iter().zip(all) {
        let found = py.by_versions(router, found);
        if router.framework == "generic" {
            loose.extend(found);
        } else {
            out.extend(found);
        }
    }
    // self.add_route('/x', f) of a class that only keeps it for later
    let kept = |op: &Op| {
        py.shared
            .borrow()
            .contains_key(&format!("own:{}:{}", op.file, op.line))
    };
    loose.retain(|op| !kept(op) || !told_again(op, &out));
    out.extend(loose);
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
/// handlers in a way that is not followed. Gives the places that need no look
/// because the routes were read elsewhere.
fn unread(py: &Py, modules: &[Rc<Module>], known: &HashSet<(usize, u32)>) -> Vec<(String, u32)> {
    let mut places = Vec::new();
    // @route('/a') of the project itself, which kept the handler in a list that
    // was given to the application later.
    let kept = |call: &Nd| {
        let whole = call
            .parent()
            .filter(|p| p.is("decorator"))
            .and_then(|d| d.parent());
        whole.is_some_and(|whole| {
            let marks = whole
                .kids()
                .iter()
                .filter(|k| k.is("decorator") && k.kids().first().is_some_and(route_shape))
                .count();
            marks == 1
                && whole
                    .field("definition")
                    .is_some_and(|d| known.contains(&d.id()))
        })
    };
    for module in modules {
        for call in module.root.all("call") {
            let Some((object, name)) = callee(&call) else {
                continue;
            };
            if name == "add_api" && call.text().contains(".y") {
                py.look(&call, "The routes are in the OpenAPI file named here.");
                continue;
            }
            if !route_shape(&call) {
                continue;
            }
            if is_reached(py, &call) {
                places.push((module.rel.clone(), call.line()));
                continue;
            }
            if kept(&call) {
                places.push((module.rel.clone(), call.line()));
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
                py.look(
                    &dec,
                    "CherryPy makes the path from the place of the object, which is not read.",
                );
            }
        }
    }
    places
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
                first(&[
                    "handler",
                    "view",
                    "view_func",
                    "controller",
                    "endpoint",
                    "callback",
                    "func",
                ]),
                first(&["method", "methods", "verb"]).map(|m| method_list(&m)),
            )
        }
        Val::List(parts) => {
            let parts = parts.borrow();
            let path = parts
                .iter()
                .filter_map(Val::as_str)
                .find(|t| t.starts_with('/'));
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
