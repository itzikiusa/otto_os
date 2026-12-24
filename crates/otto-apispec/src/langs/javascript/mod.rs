//! JavaScript and TypeScript: Express, NestJS, Fastify, Next.js, Koa, Hono,
//! Hapi, Nuxt and Nitro, SvelteKit, AdonisJS, Elysia, Restify, Remix, and any
//! other library with routes of the usual form.
//!
//! The reader loads the modules of a repository the way a program would. Calls
//! on routers build a graph; files, controllers and tables of routes add to it.
//! Afterwards every handler is followed once per route.

mod adonis;
mod answered;
mod autoload;
#[cfg(test)]
mod cases;
mod checks;
mod conventions;
mod errors;
mod eval;
mod fetch_router;
mod files;
mod glue;
mod handler;
mod inject;
mod interp;
mod loaders;
mod login;
mod nest;
mod nest_config;
mod openapi;
#[cfg(test)]
mod openapi_cases;
mod ops;
mod paths;
mod place;
mod project;
mod rewrites;
mod routers;
mod schema;
mod served;
mod stored;
#[cfg(test)]
mod tests;
mod types;
mod versions;

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use super::script::graph::{flatten, roots, told_again, Entry};
use super::script::silent::{silent, JAVASCRIPT};
use super::script::value::{Func, Val};
use super::script::{on_large_stack, unanswered, without_dead_ends, Sources};
use super::{lines, Found, LanguageReader, RepoFiles};
use crate::ast::Nd;
use crate::model::Op;
use interp::Js;
use project::{Module, Project, EXTENSIONS};
use routers::{holds_function, verb};

pub(crate) struct JavaScriptReader;

/// Words in files that may register routes. Everything they import is loaded
/// with them.
const HINTS: &[&str] = &[
    "express",
    "fastify",
    "koa",
    "hono",
    "hapi",
    "restify",
    "elysia",
    "@nestjs/",
    "@adonisjs/",
    "@ioc:Adonis",
    "from \"h3\"",
    "from 'h3'",
    "next-connect",
    "polka",
    "itty-router",
    "@tinyhttp/",
    "routing-controllers",
    "inversify",
    "tsoa",
    "@loopback/",
    "@tsed/",
    "find-my-way",
    "hyper-express",
    "restana",
    "@midwayjs/",
    "@foal/",
    "createServer",
    "oak",
    "Bun.serve",
    "from \"bun\"",
    "from 'bun'",
    "Deno.serve",
    "fetch(request,",
];

/// Clients whose calls look like routes.
const NOT_ROUTERS: &[&str] = &[
    "$",
    "jQuery",
    "axios",
    "http",
    "https",
    "$http",
    "client",
    "httpClient",
    "request",
    "supertest",
    "got",
    "ky",
    "superagent",
    "cache",
    "redis",
    "map",
    "store",
    "storage",
    "params",
    "headers",
    "page",
    "cy",
    "nock",
    "agent",
    "fetcher",
    "apiClient",
    "$api",
    "instance",
];

impl LanguageReader for JavaScriptReader {
    fn name(&self) -> &'static str {
        "JavaScript, TypeScript"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(EXTENSIONS).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut wanted: Vec<&str> = repo
            .sources(EXTENSIONS)
            .into_iter()
            .filter(|p| !p.contains(".min.") && !p.ends_with(".stories.tsx"))
            .collect();
        let known: HashSet<&str> = wanted.iter().copied().collect();
        let more: Vec<&str> = repo
            .paths()
            .filter(|p| !known.contains(p) && (routed_folder(p) || named_route(repo, p)))
            .collect();
        wanted.extend(more);
        wanted.extend(repo.paths().filter(|p| {
            let name = p.rsplit('/').next().unwrap_or(p);
            name == "package.json"
                || name == "jsconfig.json"
                || name == "tsoa.json"
                || name == "schema.json" && p.contains("/content-types/")
                || name.ends_with(".prisma")
                || name.starts_with("tsconfig") && name.ends_with(".json")
                || super::script::settings::is_env_file(p)
        }));
        let mut sources = Sources::load(repo, &wanted);
        super::script::aside::bring_in(
            repo,
            &mut sources,
            EXTENSIONS,
            "/index",
            super::script::aside::named_js,
        );
        let named = data_files(repo, &sources);
        sources.texts.extend(named);
        let cancel = repo.cancel_flag();
        on_large_stack(move || read_sources(sources, cancel))
    }
}

/// A route in a folder with the name of a folder for tests: app/api/test/route.ts
/// is /api/test in a framework that takes its paths from the folders.
fn routed_folder(rel: &str) -> bool {
    const TESTS: &[&str] = &[
        "test", "tests", "mock", "mocks", "spec", "specs", "fixtures", "vendor",
    ];
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((name, folders)) = parts.split_last() else {
        return false;
    };
    let stem = name.split('.').next().unwrap_or(name);
    let script = name
        .rsplit_once('.')
        .is_some_and(|(_, e)| EXTENSIONS.contains(&e));
    if !script
        || [".test.", ".spec.", ".mock.", ".d."]
            .iter()
            .any(|w| name.contains(w))
    {
        return false;
    }
    let pair = |a: &str, b: &str| {
        folders
            .windows(2)
            .position(|w| w == [a, b])
            .map(|at| at + 2)
    };
    let root = pair("pages", "api")
        .or_else(|| pair("server", "api"))
        .or_else(|| pair("server", "routes"))
        .or_else(|| pair("src", "routes").filter(|_| stem == "+server"))
        .or_else(|| {
            folders
                .iter()
                .position(|f| *f == "app")
                .filter(|_| stem == "route")
                .map(|at| at + 1)
        });
    let Some(root) = root else { return false };
    let aside = |f: &&str| TESTS.contains(f);
    folders[root..].iter().any(aside)
        && !folders[..root]
            .iter()
            .any(|f| aside(f) || f.starts_with("__"))
}

/// A route of Remix whose last part is test or mock: api.v1.mock.ts is
/// /api/v1/mock. Tests may lie beside the routes.
fn named_route(repo: &RepoFiles, rel: &str) -> bool {
    let ends = [".test.", ".spec.", ".mock."]
        .iter()
        .any(|w| rel.contains(w));
    if !ends
        || !rel.contains("app/routes/")
        || !matches!(rel.rsplit('.').next(), Some("ts" | "js" | "tsx" | "jsx"))
    {
        return false;
    }
    let text = repo.text(rel).unwrap_or_default();
    let route = text.contains("export") && ["loader", "action"].iter().any(|w| text.contains(w));
    route
        && !["vitest", "describe(", "test(", "it("]
            .iter()
            .any(|w| text.contains(w))
}

/// The JSON files the code reads by name, and the default file of node-config.
fn data_files(repo: &RepoFiles, sources: &Sources) -> Vec<(String, String)> {
    const MOST: usize = 200;
    const LARGEST: u64 = 100_000;
    let mut names: HashSet<&str> = HashSet::new();
    // The document that express-openapi takes its base path from may be YAML.
    let documents = sources.texts.iter().any(|(rel, t)| {
        !rel.ends_with(".json")
            && ["express-openapi", "koa-openapi"]
                .iter()
                .any(|w| t.contains(w))
    });
    let ends: &[&str] = if documents {
        &[".json", ".yml", ".yaml"]
    } else {
        &[".json"]
    };
    for text in sources.texts.values().filter(|t| !built(t)) {
        for end in ends {
            for (at, _) in text.match_indices(end) {
                let after = at + end.len();
                if !text[after..].starts_with(['"', '\'', '`']) {
                    continue;
                }
                let start = text[..at]
                    .rfind(['"', '\'', '`', '/', '}'])
                    .map_or(0, |s| s + 1);
                names.insert(&text[start..after]);
            }
        }
    }
    repo.paths()
        .filter(|p| ends.iter().any(|end| p.ends_with(end)) && !sources.texts.contains_key(*p))
        .filter(|p| {
            p.rsplit('/').next().is_some_and(|n| names.contains(n))
                || p.ends_with("config/default.json")
        })
        // Data of a few megabytes is no list of routes, and leaving it out cuts nothing.
        .filter(|p| {
            let size = repo.root().join(p).metadata().map(|m| m.len());
            size.is_ok_and(|s| s < LARGEST)
        })
        .take(MOST)
        .filter_map(|p| Some((p.to_owned(), repo.text(p)?)))
        .collect()
}

pub(crate) fn read_sources(sources: Sources, cancel: Arc<AtomicBool>) -> Found {
    let js = Js::new(Project::new(sources), cancel);
    let loaded = load_all(&js);
    run_rest(&js, &loaded);

    let mut ops = js.file_routes();
    let (sure, own) = js.controllers();
    ops.extend(sure);
    ops.extend(js.conventions());
    workers(&js, &loaded);
    let running = applications(&js);
    ops.extend(own.into_iter().filter(|op| !told_again(op, &running)));
    ops.extend(running);
    let more = middleware(&js, &ops);
    ops.extend(more);
    let known: HashSet<(usize, u32)> = handlers_of(&js);
    ops.extend(tables(&js, &loaded, &known));
    unmounted(&js);
    unread(&js, &loaded);
    finish(js, ops)
}

/// Endpoints of Astro, src/pages/api/lamps.ts with export const GET, and of
/// TanStack Start, createFileRoute('/api/lamps')({ server: { handlers } }).
fn other_endpoint(sources: &Sources) -> Option<&String> {
    let (rel, _) = sources.texts.iter().find(|(rel, text)| {
        let code = rel.ends_with(".ts") || rel.ends_with(".js");
        let start = text.contains("createFileRoute(") && text.contains("handlers");
        start
            || code
                && format!("/{rel}").contains("/src/pages/")
                && ["GET", "POST", "ALL"].iter().any(|m| {
                    text.contains(&format!("export const {m}"))
                        || text.contains(&format!("export async function {m}"))
                        || text.contains(&format!("export function {m}"))
                })
    })?;
    Some(rel)
}

fn finish(js: Js, ops: Vec<Op>) -> Found {
    let mut seen: HashSet<(String, String, Option<String>, String, u32)> = HashSet::new();
    let ops: Vec<Op> = ops
        .into_iter()
        .filter(|op| {
            seen.insert((
                op.method.clone(),
                op.path.clone(),
                op.host.clone(),
                op.file.clone(),
                op.line,
            ))
        })
        .collect();
    js.unread_documents();
    let mut needs = js.needs.take();
    unanswered(&mut needs, &ops);
    needs.extend(js.doubts.take());
    let mut notes: Vec<String> = js.notes.take().into_iter().collect();
    let truncated = cut_short(&js, &needs, &mut notes);
    let told: Vec<&str> = ops
        .iter()
        .map(|o| o.file.as_str())
        .chain(needs.iter().map(|n| n.file.as_str()))
        .collect();
    let quiet = silent(&js.project.sources, JAVASCRIPT, false, &told);
    needs.extend(quiet);
    if ops.is_empty() && needs.is_empty() {
        // Route files of Next.js, Nuxt, SvelteKit and Remix that gave nothing.
        let first = js
            .project
            .sources
            .texts
            .keys()
            .find(|rel| routed_folder(rel) || rel.contains("+page.server."))
            .or_else(|| other_endpoint(&js.project.sources));
        needs.extend(first.map(|rel| crate::NeedsLook {
            file: rel.clone(),
            line: 1,
            text: rel.clone(),
            reason: "This file looks like a route by its place, but no route was found.".to_owned(),
        }));
    }
    let mut settled = js.undone.take();
    let ops = without_dead_ends(ops, &mut notes, &mut settled);
    Found {
        ops,
        components: js.components.take(),
        needs_look: needs,
        notes,
        truncated,
        settled,
    }
}

/// Whether code that may hold routes ran for longer than it is followed. Every
/// place where that happened is said.
fn cut_short(js: &Js, needs: &[crate::NeedsLook], notes: &mut Vec<String>) -> bool {
    let places = js.stopped.take();
    if places.is_empty() {
        return false;
    }
    notes.push(crate::langs::script::fuel::told(&places));
    let reached = js.reached.borrow();
    let modules = js.modules.borrow();
    places.iter().any(|(rel, _)| {
        needs.iter().any(|n| n.file == *rel)
            || reached
                .iter()
                .any(|(id, _)| modules.get(*id).is_some_and(|m| m.rel == *rel))
    })
}

/// Whether a package is imported, and not only a word of the text.
fn names_package(text: &str, hint: &str) -> bool {
    if hint.contains(['"', '\'', 'S', '.', '(']) {
        return text.contains(hint);
    }
    text.match_indices(hint).any(|(at, _)| {
        text[..at].ends_with(['"', '\'', '`', '/', ':', '@'])
            && !text[at + hint.len()..]
                .starts_with(|c: char| c.is_alphanumeric() && !hint.ends_with('/'))
    })
}

/// A bundle made by a tool: far larger than anything written by hand, or all
/// on a few lines.
pub(super) fn built(text: &str) -> bool {
    const LARGEST: usize = 1_000_000;
    const SMALL: usize = 40_000;
    text.len() > LARGEST || (text.len() > SMALL && text.len() / text.lines().count().max(1) > 500)
}

/// Files that import one with a server in it: new App([new Users()]) may stand
/// in a file that names no library at all.
fn starters(js: &Js, wanted: &[String]) -> Vec<String> {
    let texts = &js.project.sources.texts;
    let mut servers: HashSet<String> = wanted
        .iter()
        .filter(|rel| {
            texts
                .get(*rel)
                .is_some_and(|t| HINTS.iter().any(|h| names_package(t, h)))
        })
        .cloned()
        .collect();
    let rest: Vec<(&String, Vec<&str>)> = texts
        .iter()
        .filter(|(rel, text)| {
            let code = rel
                .rsplit_once('.')
                .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext));
            code && !rel.ends_with(".d.ts") && !built(text) && !wanted.contains(rel)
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
                named.iter().any(|spec| {
                    matches!(js.project.resolve(spec, rel), project::Target::File(f) if servers.contains(&f))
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

/// What a text imports, by the words before each quoted name.
fn sources_named(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for quote in ['"', '\''] {
        for word in ["from ", "from", "import ", "import(", "require("] {
            let start = format!("{word}{quote}");
            for (at, _) in text.match_indices(&start) {
                let rest = &text[at + start.len()..];
                if let Some(end) = rest.find(quote).filter(|e| *e < 200) {
                    out.push(&rest[..end]);
                }
            }
        }
    }
    out
}

/// The application and its route files may import each other, and then it
/// matters where the program starts: at the file that runs the application, or
/// else at the one that makes it.
fn start_rank(text: &str) -> u8 {
    const RUNS: &[&str] = &[".listen(", "serve(", "createServer(", "NestFactory.create"];
    const MAKES: &[&str] = &[
        "express()",
        "astify(",
        "new Koa(",
        "new Hono",
        "new Elysia(",
        "new OpenAPIHono",
        "restify.createServer",
        ".server(",
        "new Application(",
    ];
    if RUNS.iter().any(|w| text.contains(w)) {
        0
    } else if MAKES.iter().any(|w| text.contains(w)) {
        1
    } else {
        2
    }
}

/// Load every module that may have to do with routes.
fn load_all(js: &Js) -> Vec<Rc<Module>> {
    let mut wanted: Vec<String> = js
        .project
        .sources
        .texts
        .iter()
        .filter(|(rel, text)| {
            let code = rel
                .rsplit_once('.')
                .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext));
            code && !rel.ends_with(".d.ts")
                && !built(text)
                && (HINTS.iter().any(|h| names_package(text, h)) || lines::has_js_route_token(text))
        })
        .map(|(rel, _)| rel.clone())
        .collect();
    let more = starters(js, &wanted);
    wanted.extend(more);
    // Named middleware has to be there before the routes that use it.
    wanted.sort_by_cached_key(|rel| {
        let text = js.project.sources.texts.get(rel);
        let start = text.map_or(2, |t| start_rank(t));
        (!rel.contains("start/kernel."), start, rel.clone())
    });
    if js.project.sources.texts.values().any(|text| built(text)) {
        js.notes.borrow_mut().insert(
            "Bundles made by a tool are not read for routes, only the code they are made of."
                .to_owned(),
        );
    }
    for rel in &wanted {
        js.load(rel);
    }
    // Loading brought in others.
    let modules = js.modules.borrow().clone();
    modules.into_iter().filter(|m| m.started.get()).collect()
}

// ----- Code nobody called -----

/// Whether something is called what applications and routers are called.
fn router_name(object: &str) -> bool {
    let last = object.rsplit('.').next().unwrap_or(object).to_lowercase();
    ["app", "router", "server", "fastify", "route", "routes"].contains(&last.as_str())
        || last.ends_with("router")
}

/// Whether a call has the form of a route, by its text alone.
fn route_shape(call: &Nd) -> bool {
    let Some(callee) = interp::callee_of(call) else {
        return false;
    };
    if !callee.is("member_expression") {
        return false;
    }
    let name = callee.field_text("property");
    if verb(&name).is_none() && !matches!(name.as_str(), "route" | "use" | "register" | "group") {
        return false;
    }
    let object = callee.field_text("object");
    let last = object.rsplit('.').next().unwrap_or(&object);
    if NOT_ROUTERS.contains(&last) {
        return false;
    }
    let args = call
        .field("arguments")
        .map(|a| a.kids())
        .unwrap_or_default();
    let starts = args.first().is_some_and(|a| match a.kind() {
        "string" | "template_string" => {
            let text = a.text().trim_matches(['"', '\'', '\x60']);
            text.starts_with('/') || text.is_empty()
        }
        "object" => name == "route" && a.text().contains("url") || a.text().contains("path"),
        // A path from somewhere else, where the rest leaves no doubt.
        "identifier"
        | "member_expression"
        | "subscript_expression"
        | "binary_expression"
        | "regex"
        | "array" => {
            verb(&name).is_some() && router_name(&object) && args.last().is_some_and(is_function)
        }
        _ => false,
    });
    let handled = args.iter().skip(1).any(|a| {
        matches!(
            a.kind(),
            "arrow_function"
                | "function_expression"
                | "member_expression"
                | "array"
                | "identifier"
                | "call_expression"
        )
    });
    starts && (handled || args.first().is_some_and(|a| a.is("object")))
}

fn is_function(nd: &Nd) -> bool {
    matches!(
        nd.kind(),
        "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition"
            | "generator_function_declaration"
    )
}

/// Whether a call makes an application, by its text alone.
fn starts_application(call: &Nd) -> bool {
    let field = if call.is("new_expression") {
        "constructor"
    } else {
        "function"
    };
    let callee = call.field_text(field);
    let callee = callee.trim();
    if callee.starts_with("NestFactory.create") {
        return true;
    }
    matches!(
        callee.rsplit('.').next().unwrap_or(callee),
        "express"
            | "fastify"
            | "Fastify"
            | "Koa"
            | "Hono"
            | "OpenAPIHono"
            | "Elysia"
            | "restify"
            | "polka"
            | "createExpressServer"
            | "createKoaServer"
            | "createRouter"
    ) || callee.to_lowercase().starts_with("hapi.")
        || callee == "restify.createServer"
}

/// Run functions that make an application or hold routes, and that nothing
/// called: tests, scripts and other packages may be what calls them.
fn run_rest(js: &Js, modules: &[Rc<Module>]) {
    let mut done: HashSet<(usize, u32)> = HashSet::new();
    js.start_plugins();
    // Applications first, as they give the routers of other functions a place.
    run_holding(
        js,
        modules,
        &mut done,
        "call_expression",
        starts_application,
    );
    run_holding(js, modules, &mut done, "new_expression", starts_application);
    run_holding(js, modules, &mut done, "call_expression", route_shape);
}

fn run_holding(
    js: &Js,
    modules: &[Rc<Module>],
    done: &mut HashSet<(usize, u32)>,
    kind: &str,
    holds: fn(&Nd) -> bool,
) {
    for module in modules {
        for call in module.root.all(kind) {
            if js.reached.borrow().contains(&call.id()) || !holds(&call) {
                continue;
            }
            // The outermost function around it.
            let mut outer: Option<Nd> = None;
            let mut at = call.parent();
            while let Some(nd) = at {
                if is_function(&nd) {
                    outer = Some(nd.clone());
                }
                at = nd.parent();
            }
            let Some(outer) = outer else { continue };
            if !done.insert(outer.id()) {
                continue;
            }
            if outer.is("method_definition") {
                run_method(js, &outer);
                continue;
            }
            let func = Rc::new(Func {
                name: outer.field_text("name"),
                nd: outer.clone(),
                scope: Rc::clone(&module.scope),
                this: None,
                owner: None,
                module: module.id,
                decorators: Vec::new(),
                props: RefCell::new(Vec::new()),
            });
            let args = stand_ins(js, &func);
            js.call_func(&func, args, None, None);
        }
    }
}

fn stand_ins(js: &Js, func: &Rc<Func>) -> Vec<Val> {
    js.params_of(&func.nd)
        .iter()
        .map(|p| match &p.ty {
            Some(ty) => Val::typed(js.type_here(ty, &func.scope), Some(ty)),
            None => Val::opaque(Some(&p.pattern)),
        })
        .collect()
}

fn run_method(js: &Js, method: &Nd) {
    let Some(body) = method.parent() else { return };
    let Some(owner) = body.parent() else { return };
    let class = js
        .classes
        .borrow()
        .iter()
        .find(|c| c.nd.id() == owner.id())
        .cloned();
    let Some(class) = class else { return };
    let name = method.field_text("name");
    let this = js.stand_in(&class);
    if name == "constructor" {
        return;
    }
    if let Some(func) = class.method(&name) {
        let args = stand_ins(js, &func);
        js.call_func(&func, args, Some(this), None);
    }
}

// ----- What was registered -----

/// export default { async fetch(request, env) {} } of a Worker
fn workers(js: &Js, modules: &[Rc<Module>]) {
    for module in modules {
        let Some(whole @ Val::Map(_)) = js.export_of(module.id, "default") else {
            continue;
        };
        let run = whole
            .entry("fetch")
            .filter(|f| matches!(f, Val::Func(func) if func.nd.f.rel == module.rel));
        if let Some(run) = run {
            js.plain_server("fetch", run, None);
        }
    }
}

fn applications(js: &Js) -> Vec<Op> {
    let routers = js.routers.borrow().clone();
    let mut out = Vec::new();
    let mut loose = Vec::new();
    for router in roots(&routers) {
        let found = js.routes_of(&router);
        if router.framework == "generic" {
            loose.extend(found);
        } else {
            out.extend(found);
        }
    }
    // this.route('GET', '/x', f) of a class that only keeps it for later
    loose.retain(|op| !js.kept_by_own_code(&op.file, op.line) || !told_again(op, &out));
    out.extend(loose);
    out
}

/// Paths that middleware of an application answers without a route.
fn middleware(js: &Js, known: &[Op]) -> Vec<Op> {
    let routers = js.routers.borrow().clone();
    let mut out: Vec<Op> = Vec::new();
    for router in roots(&routers) {
        let plain = router.prop("%plain").and_then(|p| p.as_str());
        if plain.is_none()
            && !matches!(
                router.framework,
                "express" | "koa" | "hono" | "fastify" | "restify"
            )
        {
            continue;
        }
        let (framework, label) = match plain.as_deref() {
            Some("node") => ("express", "generic"),
            Some(_) => ("next", "generic"),
            None => (router.framework, router.framework),
        };
        let entries = router.data.borrow().entries.clone();
        for entry in entries {
            let Entry::Use(used) = entry else { continue };
            if !matches!(&used.path, None | Some(Ok(_))) {
                continue;
            }
            if used
                .path
                .as_ref()
                .is_some_and(|p| !matches!(p.as_deref(), Ok("" | "/" | "*" | "/*")))
            {
                continue;
            }
            for hook in routers::flat(&used.handlers) {
                for gate in js.gates(framework, label, &hook) {
                    let mut all = known.to_vec();
                    all.extend(out.iter().cloned());
                    out.extend(js.answered(&gate, &all));
                }
            }
        }
    }
    out
}

/// Routes on routers that no application uses.
fn unmounted(js: &Js) {
    let routers = js.routers.borrow().clone();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut used: Vec<usize> = Vec::new();
    for router in &routers {
        if router.is_app && !router.data.borrow().mounted {
            let rules = ops::rules_of(router.framework);
            for flat in flatten(router, &rules) {
                used.extend(flat.chain.iter().map(|r| r.id));
            }
        }
    }
    for router in &routers {
        if used.contains(&router.id) || router.is_app && !router.data.borrow().mounted {
            continue;
        }
        // next-connect routers belong to the file they are in.
        if router.prop("%route").is_some() && !router.data.borrow().mounted {
            continue;
        }
        if !seen.insert(router.id) {
            continue;
        }
        let entries = router.data.borrow().entries.clone();
        for entry in entries {
            if let Entry::Route(route) = entry {
                let path = match &route.path {
                    Ok(path) | Err(path) => path.clone(),
                };
                js.look_at(
                    &route.file,
                    route.line,
                    &format!("{} {path}", route.methods.join(",")),
                    "No application that uses this router was found, so its full path is not known.",
                );
            }
        }
    }
}

/// Calls that look like routes and never ran.
fn unread(js: &Js, modules: &[Rc<Module>]) {
    for module in modules {
        for call in module.root.all("call_expression") {
            if js.reached.borrow().contains(&call.id()) || !route_shape(&call) {
                continue;
            }
            let args = call
                .field("arguments")
                .map(|a| a.kids())
                .unwrap_or_default();
            let inline = args.iter().skip(1).any(is_function);
            let callee = interp::callee_of(&call);
            let object = callee
                .as_ref()
                .map(|f| f.field_text("object"))
                .unwrap_or_default();
            let named = router_name(&object);
            let method = callee
                .as_ref()
                .map(|f| f.field_text("property"))
                .unwrap_or_default();
            let plain = verb(&method).is_some();
            if plain && (inline || named) {
                js.look(&call, "The code around this route could not be followed.");
            }
        }
    }
}

// ----- Tables of routes -----

/// The functions that are handlers of registered routes already.
fn handlers_of(js: &Js) -> HashSet<(usize, u32)> {
    let mut out = HashSet::new();
    for router in js.routers.borrow().iter() {
        for entry in &router.data.borrow().entries {
            if let Entry::Route(route) = entry {
                for val in routers::flat(&route.handlers) {
                    collect(&val, &mut out, 0);
                }
            }
        }
    }
    out
}

fn collect(val: &Val, out: &mut HashSet<(usize, u32)>, depth: u32) {
    match val {
        Val::Func(func) => {
            out.insert(func.nd.id());
        }
        Val::Map(map) if depth < 4 => {
            for (_, inner) in map.items.borrow().iter() {
                collect(inner, out, depth + 1);
            }
        }
        Val::Sym(_) if depth < 4 => {
            if let Some((_, args, _)) = val.as_call() {
                for arg in args {
                    collect(arg, out, depth + 1);
                }
            }
        }
        _ => {}
    }
}

/// Lists such as [{ method: 'GET', path: '/x', handler }] and objects such as
/// { 'GET /x': handler } that some library outside the repository reads.
fn tables(js: &Js, modules: &[Rc<Module>], known: &HashSet<(usize, u32)>) -> Vec<Op> {
    let mut out = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for module in modules {
        let vars = module.scope.vars.borrow().clone();
        let mut vars: Vec<(String, Val)> = vars.into_iter().collect();
        vars.sort_by(|a, b| a.0.cmp(&b.0));
        let mut vals: Vec<Val> = vars.into_iter().map(|(_, v)| v).collect();
        vals.extend(module.exports.items.borrow().iter().map(|(_, v)| v.clone()));
        vals.extend(module.whole.borrow().clone());
        for val in vals {
            if !seen.insert(val.address()) {
                continue;
            }
            match &val {
                Val::List(items) => {
                    for item in items.borrow().iter() {
                        out.extend(table_entry(js, item, known));
                    }
                }
                Val::Map(map) => {
                    for (key, handler) in map.items.borrow().iter() {
                        let Some((method, path)) = key.split_once(' ') else {
                            continue;
                        };
                        let path = path.trim();
                        let handled = holds_function(handler, 1);
                        if method != method.to_uppercase() || !path.starts_with('/') || !handled {
                            continue;
                        }
                        let Some(method) = verb(method) else { continue };
                        let mut names = HashSet::new();
                        collect(handler, &mut names, 0);
                        if names.iter().any(|n| known.contains(n)) {
                            continue;
                        }
                        let place = val.place().unwrap_or((module.rel.clone(), 1));
                        let line = key_line(js, &place, key).unwrap_or(place.1);
                        out.extend(generic(js, &method, path, handler, None, (place.0, line)));
                    }
                }
                _ => {}
            }
        }
    }
    out.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
    out
}

/// The line a key of an object is written on.
fn key_line(js: &Js, place: &(String, u32), key: &str) -> Option<u32> {
    let text = js.project.sources.text(&place.0)?;
    let at = text
        .lines()
        .skip(place.1.saturating_sub(1) as usize)
        .position(|l| l.contains(key))?;
    u32::try_from(at).ok().map(|n| n + place.1)
}

fn table_entry(js: &Js, item: &Val, known: &HashSet<(usize, u32)>) -> Vec<Op> {
    let first = |keys: &[&str]| keys.iter().find_map(|k| item.entry(k));
    let Some(path) = first(&["path", "url", "route", "pattern"]).and_then(|p| p.as_str()) else {
        return Vec::new();
    };
    let Some(handler) = first(&["handler", "controller", "action", "callback", "fn"]) else {
        return Vec::new();
    };
    if !path.starts_with('/') || !holds_function(&handler, 1) {
        return Vec::new();
    }
    let mut names = HashSet::new();
    collect(&handler, &mut names, 0);
    if names.iter().any(|n| known.contains(n)) {
        return Vec::new();
    }
    let methods: Vec<String> = first(&["method", "verb", "methods"])
        .map(|m| m.items())
        .unwrap_or_default()
        .iter()
        .filter_map(Val::as_str)
        .filter_map(|m| verb(&m))
        .collect();
    let before = first(&["middleware", "middlewares", "before", "preHandler"]);
    let Some(place) = item.place() else {
        return Vec::new();
    };
    methods
        .iter()
        .flat_map(|m| generic(js, m, &path, &handler, before.as_ref(), place.clone()))
        .collect()
}

fn generic(
    js: &Js,
    method: &str,
    path: &str,
    handler: &Val,
    before: Option<&Val>,
    place: (String, u32),
) -> Vec<Op> {
    let forms = match js.forms_of("generic", &place.0, path) {
        Ok(forms) => forms,
        Err(reason) => {
            js.look_at(&place.0, place.1, &format!("{method} {path}"), &reason);
            return Vec::new();
        }
    };
    js.direct(ops::Direct {
        framework: "express",
        label: "generic",
        method,
        file: place.0,
        line: place.1,
        forms: &forms,
        handler: handler.clone(),
        before: before
            .map(|b| routers::flat(std::slice::from_ref(b)))
            .unwrap_or_default(),
        options: None,
        notes: vec![
            "Read from a table of routes; a prefix it is used with is not known.".to_owned(),
        ],
    })
}
