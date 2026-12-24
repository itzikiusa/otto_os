//! Reads every project under `conformance/` and compares the result with what
//! the running framework reported about itself (`truth.json`).
//!
//! Each project is a test of its own, so a red one names its framework. Any
//! difference fails: a route that is missing or made up, a parameter, a body, a
//! status, a login, a route of run time that nothing points at, and a remark
//! that points at nothing. `table_of_all_projects` prints them side by side.

// What calling a route showed stands beside what the framework declares, in
// `observed` of an operation. Keys are missing where nothing was seen:
//
//     "observed": {
//       "request":    { "<mime>": SHAPE },
//       "parameters": [ { "name": "…", "in": "query" } ],
//       "responses":  { "<status>": { "<mime>": SHAPE } }
//     }
//
// SHAPE is a small schema of `type`, `properties`, `items`, `format: binary` for
// a file and `nullable` where null was seen; `{}` is "seen, type not known". A
// request and the parameters hold only what the handler was shown to read.
// `echo: true` marks a part of an answer that is the request body sent back as it
// came: two different bodies were sent and both came back.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use ignore::WalkBuilder;
use otto_apispec::{read_repo, validate, ReadOptions, RepoApi};
use serde_json::{json, Map, Value};

macro_rules! projects {
    ($($name:ident => $folder:literal,)*) => {
        /// Folders below `conformance/` that have a test.
        const PROJECTS: &[&str] = &[$($folder),*];
        $(
            #[test]
            fn $name() {
                let row = compare($folder);
                assert!(row.is_right(), "{}\n{}", table(&[&row]), row.details());
            }
        )*
    };
}

projects! {
    cpp_cpp_httplib => "cpp/cpp-httplib",
    cpp_cpprestsdk => "cpp/cpprestsdk",
    cpp_crow => "cpp/crow",
    cpp_drogon => "cpp/drogon",
    cpp_lithium => "cpp/lithium",
    cpp_oatpp => "cpp/oatpp",
    cpp_pistache => "cpp/pistache",
    cpp_poco => "cpp/poco",
    cpp_restinio => "cpp/restinio",
    cpp_userver => "cpp/userver",
    dart_alfred => "dart/alfred",
    dart_angel3 => "dart/angel3",
    dart_conduit => "dart/conduit",
    dart_dart_frog => "dart/dart_frog",
    dart_serverpod => "dart/serverpod",
    dart_shelf_router => "dart/shelf_router",
    dotnet_aspnet_controllers => "dotnet/aspnet-controllers",
    dotnet_aspnet_minimal => "dotnet/aspnet-minimal",
    dotnet_carter => "dotnet/carter",
    dotnet_falco => "dotnet/falco",
    dotnet_fast_endpoints => "dotnet/fast-endpoints",
    dotnet_giraffe => "dotnet/giraffe",
    dotnet_nancy => "dotnet/nancy",
    dotnet_razor_pages => "dotnet/razor-pages",
    dotnet_servicestack => "dotnet/servicestack",
    dotnet_web_api_2 => "dotnet/web-api-2",
    go_beego => "go/beego",
    go_chi => "go/chi",
    go_echo => "go/echo",
    go_echo_v4 => "go/echo-v4",
    go_fiber => "go/fiber",
    go_fiber_v2 => "go/fiber-v2",
    go_gin => "go/gin",
    go_go_restful => "go/go-restful",
    go_go_zero => "go/go-zero",
    go_gorilla_mux => "go/gorilla-mux",
    go_hertz => "go/hertz",
    go_httprouter => "go/httprouter",
    go_huma => "go/huma",
    go_iris => "go/iris",
    go_net_http => "go/net-http",
    java_dropwizard => "java/dropwizard",
    java_helidon => "java/helidon",
    java_javalin => "java/javalin",
    java_jersey => "java/jersey",
    java_micronaut => "java/micronaut",
    java_play => "java/play",
    java_quarkus => "java/quarkus",
    java_spring_mvc => "java/spring-mvc",
    java_spring_webflux => "java/spring-webflux",
    java_vertx_web => "java/vertx-web",
    javascript_adonisjs => "javascript/adonisjs",
    javascript_elysia => "javascript/elysia",
    javascript_express => "javascript/express",
    javascript_express_v4 => "javascript/express-v4",
    javascript_fastify => "javascript/fastify",
    javascript_hapi => "javascript/hapi",
    javascript_hapi_glue => "javascript/hapi-glue",
    javascript_hono => "javascript/hono",
    javascript_hono_hosts => "javascript/hono-hosts",
    javascript_koa => "javascript/koa",
    javascript_nestjs => "javascript/nestjs",
    javascript_nextjs => "javascript/nextjs",
    javascript_nextjs_options => "javascript/nextjs-options",
    javascript_nuxt => "javascript/nuxt",
    javascript_remix => "javascript/remix",
    javascript_remix_v3 => "javascript/remix-v3",
    javascript_restify => "javascript/restify",
    javascript_sveltekit => "javascript/sveltekit",
    kotlin_hexagon => "kotlin/hexagon",
    kotlin_http4k => "kotlin/http4k",
    kotlin_javalin => "kotlin/javalin",
    kotlin_jooby => "kotlin/jooby",
    kotlin_ktor => "kotlin/ktor",
    kotlin_micronaut => "kotlin/micronaut",
    kotlin_quarkus => "kotlin/quarkus",
    kotlin_spark => "kotlin/spark",
    kotlin_spring => "kotlin/spring",
    kotlin_vertx_web => "kotlin/vertx-web",
    php_laravel => "php/laravel",
    php_laravel_verbs => "php/laravel-verbs",
    php_slim => "php/slim",
    php_symfony => "php/symfony",
    php_symfony_doctrine => "php/symfony-doctrine",
    python_aiohttp => "python/aiohttp",
    python_bottle => "python/bottle",
    python_django => "python/django",
    python_django_ninja => "python/django-ninja",
    python_django_rest_framework => "python/django-rest-framework",
    python_falcon => "python/falcon",
    python_falcon_wsgi => "python/falcon-wsgi",
    python_fastapi => "python/fastapi",
    python_flask => "python/flask",
    python_flask_hosts => "python/flask-hosts",
    python_flask_restful => "python/flask-restful",
    python_flask_smorest => "python/flask-smorest",
    python_litestar => "python/litestar",
    python_pyramid => "python/pyramid",
    python_pyramid_traversal => "python/pyramid-traversal",
    python_sanic => "python/sanic",
    python_starlette => "python/starlette",
    python_tornado => "python/tornado",
    ruby_grape => "ruby/grape",
    ruby_rails => "ruby/rails",
    ruby_rails_api => "ruby/rails-api",
    ruby_sinatra => "ruby/sinatra",
    rust_actix_web => "rust/actix-web",
    rust_axum => "rust/axum",
    rust_dropshot => "rust/dropshot",
    rust_gotham => "rust/gotham",
    rust_loco => "rust/loco",
    rust_ntex => "rust/ntex",
    rust_poem => "rust/poem",
    rust_rocket => "rust/rocket",
    rust_salvo => "rust/salvo",
    rust_tide => "rust/tide",
    rust_warp => "rust/warp",
    swift_hummingbird => "swift/hummingbird",
    swift_hummingbird_router => "swift/hummingbird-router",
    swift_kitura => "swift/kitura",
    swift_perfect => "swift/perfect",
    swift_vapor => "swift/vapor",
    zig_http_zig => "zig/http.zig",
    zig_jetzig => "zig/jetzig",
    zig_tokamak => "zig/tokamak",
    zig_zap => "zig/zap",
}

#[test]
fn every_project_has_a_test() {
    let found = projects_on_disk();
    let without: Vec<&String> = found
        .iter()
        .filter(|p| !PROJECTS.contains(&p.as_str()))
        .collect();
    assert!(
        without.is_empty(),
        "add a line to projects! in tests/conformance.rs for {without:?}"
    );
    for project in PROJECTS {
        assert!(
            found.iter().any(|f| f == project),
            "{project} has no truth.json"
        );
    }
}

/// Fails as soon as one project does, so that the table is shown.
#[test]
fn table_of_all_projects() {
    let rows: Vec<Row> = PROJECTS.iter().map(|p| compare(p)).collect();
    let table = table(&rows.iter().collect::<Vec<_>>());
    println!("{table}");
    assert!(rows.iter().all(Row::is_right), "\n{table}");
}

// ------------------------------------------------------------------- projects

fn conformance_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance")
}

/// Files of a folder without what a package manager or a build put there, which
/// the projects' own `.gitignore` files name.
fn files(root: &Path) -> impl Iterator<Item = ignore::DirEntry> {
    WalkBuilder::new(root)
        .standard_filters(false)
        .git_ignore(true)
        .require_git(false)
        .filter_entry(|e| e.file_name() != "node_modules" && e.file_name() != "target")
        .build()
        .flatten()
}

fn projects_on_disk() -> Vec<String> {
    let root = conformance_dir();
    let mut out: Vec<String> = files(&root)
        .filter(|e| e.file_name() == "truth.json")
        .filter_map(|e| {
            let folder = e.path().parent()?.strip_prefix(&root).ok()?;
            Some(folder.to_string_lossy().replace('\\', "/"))
        })
        .collect();
    out.sort();
    out
}

/// Files that ask the framework for its routes are not part of the project.
fn is_listing_tool(rel: &Path) -> bool {
    let name = rel.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.unwrap_or_default();
    name.to_lowercase().starts_with("truth")
        || name.contains("Truth")
        || name.ends_with("_test.go")
        || rel.components().any(|c| c.as_os_str() == "truth")
}

fn copy_without_tools(from: &Path, to: &Path) {
    for entry in files(from) {
        let rel = entry.path().strip_prefix(from).expect("inside");
        if !entry.file_type().is_some_and(|t| t.is_file()) || is_listing_tool(rel) {
            continue;
        }
        let target = to.join(rel);
        std::fs::create_dir_all(target.parent().expect("folder")).expect("folder");
        std::fs::copy(entry.path(), target).expect("copy");
    }
}

/// Whether a reader for the language of a project is registered. A reader for
/// several languages names them all, as in `Java, Kotlin`.
fn has_reader(project: &str) -> bool {
    let folder = project.split('/').next().unwrap_or(project);
    let names: &[&str] = match folder {
        "cpp" => &["c++", "c/c++", "cpp"],
        "dotnet" => &[".net", "c#", "f#", "dotnet"],
        "javascript" => &["javascript", "typescript"],
        other => &[other],
    };
    otto_apispec::languages().iter().any(|reader| {
        reader
            .to_lowercase()
            .split([',', ' '])
            .any(|word| names.contains(&word))
    })
}

// ----------------------------------------------------------------- one result

#[derive(Default)]
struct Row {
    name: String,
    /// The truth was taken from the running framework.
    verified: bool,
    expected: usize,
    found: usize,
    missing: Vec<String>,
    extra: Vec<String>,
    /// Parameters, bodies, statuses and login.
    fields: Vec<String>,
    /// Run-time routes nothing points at, and remarks that point at nothing.
    look: Vec<String>,
    /// The project could not be compared, or the document is not valid.
    broken: Vec<String>,
    /// Statuses that were neither declared nor seen. They are printed and do not
    /// fail: the truth does not claim to hold every answer.
    unproven: Vec<String>,
    /// Bodies, parts of them and parameters that nothing declared or showed, so
    /// that nobody knows whether they are right. Printed as well.
    open: Vec<String>,
}

impl Row {
    fn is_right(&self) -> bool {
        self.lists().iter().all(|(_, items)| items.is_empty())
    }

    fn lists(&self) -> [(&'static str, &Vec<String>); 5] {
        [
            ("missing", &self.missing),
            ("extra", &self.extra),
            ("field", &self.fields),
            ("look", &self.look),
            ("broken", &self.broken),
        ]
    }

    fn details(&self) -> String {
        let mut out = String::new();
        let more = [("unproven", &self.unproven), ("open", &self.open)];
        for (what, items) in self.lists().into_iter().chain(more) {
            for item in items {
                let _ = writeln!(out, "{what}: {item}");
            }
        }
        out
    }
}

fn table(rows: &[&Row]) -> String {
    let mut out = format!(
        "{:<36}{:>9}{:>7}{:>9}{:>7}{:>19}{:>6}{:>10}{:>6}\n",
        "framework",
        "expected",
        "found",
        "missing",
        "extra",
        "field differences",
        "look",
        "unproven",
        "open"
    );
    for row in rows {
        let mark = if row.verified { "" } else { " (not run)" };
        let _ = writeln!(
            out,
            "{:<36}{:>9}{:>7}{:>9}{:>7}{:>19}{:>6}{:>10}{:>6}{}",
            format!("{}{mark}", row.name),
            row.expected,
            row.found,
            row.missing.len(),
            row.extra.len(),
            row.fields.len(),
            row.look.len(),
            row.unproven.len(),
            row.open.len(),
            row.broken
                .first()
                .map_or_else(String::new, |b| format!("  {b}")),
        );
    }
    out
}

// ------------------------------------------------------------------ comparing

const ANY: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

/// Whether the truth says something here. It writes "unknown" for what the
/// framework did not declare and no call showed; an empty schema says nothing
/// either.
fn is_told(value: &Value) -> bool {
    !value.is_null() && value != "unknown" && *value != json!({})
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

/// Names of the parameters in a path.
fn names_in(path: &str) -> Vec<&str> {
    path.split('{')
        .skip(1)
        .filter_map(|p| p.split_once('}').map(|(n, _)| n))
        .collect()
}

/// Path with `{}` for every parameter; a closing slash stays.
fn shape(path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in path.chars() {
        match c {
            '{' => {
                inside = true;
                out.push_str("{}");
            }
            '}' => inside = false,
            _ if inside => {}
            c => out.push(c),
        }
    }
    out
}

/// One operation of the document, wherever it had to be put.
struct Reported<'a> {
    method: String,
    path: String,
    op: &'a Value,
    taken: bool,
}

fn reported(api: &RepoApi) -> Vec<Reported<'_>> {
    let mut out = Vec::new();
    for (path, item) in api.spec["paths"].as_object().into_iter().flatten() {
        for (method, op) in item.as_object().into_iter().flatten() {
            let known = [
                "get", "put", "post", "delete", "patch", "options", "head", "trace",
            ];
            if known.contains(&method.as_str()) {
                out.push(Reported {
                    method: method.to_uppercase(),
                    path: path.clone(),
                    op,
                    taken: false,
                });
            }
        }
        for extra in list(item, "x-otto-operations") {
            out.push(Reported {
                method: text(extra, "method").to_owned(),
                path: text(extra, "path").to_owned(),
                op: &extra["operation"],
                taken: false,
            });
        }
    }
    out
}

/// Take the operation for a route: the one written the same way, or else one
/// that differs in parameter names only.
fn take<'a>(all: &mut [Reported<'a>], method: &str, path: &str) -> Option<(String, &'a Value)> {
    let wanted = shape(path);
    let at = all
        .iter()
        .position(|r| !r.taken && r.method == method && r.path == path)
        .or_else(|| {
            all.iter()
                .position(|r| !r.taken && r.method == method && shape(&r.path) == wanted)
        })?;
    all[at].taken = true;
    Some((all[at].path.clone(), all[at].op))
}

fn compare(project: &str) -> Row {
    let folder = conformance_dir().join(project);
    let truth = std::fs::read_to_string(folder.join("truth.json")).expect("truth.json");
    let truth: Value = serde_json::from_str(&truth).expect("truth.json is JSON");
    let mut row = Row {
        name: project.to_owned(),
        verified: truth["verified_by_running"].as_bool().unwrap_or(false),
        expected: list(&truth, "operations").len(),
        ..Row::default()
    };
    if !has_reader(project) {
        row.broken.push(format!(
            "no reader for this language is registered in langs::readers(), which has {}",
            otto_apispec::languages().join("; ")
        ));
        return row;
    }
    let dir = tempfile::tempdir().expect("temp folder");
    copy_without_tools(&folder, dir.path());
    let api = read_repo(dir.path(), &ReadOptions::default()).expect("read");
    row.broken = validate(&api.spec);
    let mut all = reported(&api);
    if all.len() != api.operations.len() {
        row.broken.push(format!(
            "the document has {} operations and the report {}",
            all.len(),
            api.operations.len()
        ));
    }

    // Routes for one method first: one for every method covers what is left.
    let truth_types = json!({ "components": { "schemas": truth["components"] } });
    let sides = Sides {
        truth: &truth_types,
        found: &api.spec,
        names: path_names(&truth),
    };
    let (any, single): (Vec<&Value>, Vec<&Value>) = list(&truth, "operations")
        .iter()
        .partition(|o| text(o, "method") == "ANY");
    let has_single = |method: &str, path: &str| {
        single
            .iter()
            .any(|o| text(o, "method") == method && shape(text(o, "path")) == shape(path))
    };
    for wanted in &single {
        let (method, path) = (text(wanted, "method"), text(wanted, "path"));
        let key = format!("{method} {path}");
        match take(&mut all, method, path) {
            Some((at, op)) => {
                row.found += 1;
                sides.check(&key, wanted, &at, op, &mut row);
            }
            None => row.missing.push(key),
        }
    }
    for wanted in &any {
        let path = text(wanted, "path");
        let mut absent = Vec::new();
        // A framework may name the methods that "every" stands for.
        let stands_for = list(wanted, "any_methods");
        let covers = |m: &str| stands_for.is_empty() || stands_for.iter().any(|s| s == m);
        for method in ANY.iter().filter(|m| covers(m) && !has_single(m, path)) {
            match take(&mut all, method, path) {
                Some((at, op)) => {
                    let key = format!("{method} {path}");
                    sides.check(&key, wanted, &at, op, &mut row);
                }
                None => absent.push(*method),
            }
        }
        if absent.is_empty() {
            row.found += 1;
        } else {
            row.missing
                .push(format!("ANY {path} (not {})", absent.join(", ")));
        }
        for left in all.iter_mut().filter(|r| shape(&r.path) == shape(path)) {
            left.taken = true;
        }
    }
    for left in all.iter().filter(|r| !r.taken) {
        let implied = list(&truth, "implicit").iter().any(|i| {
            shape(text(i, "path")) == shape(&left.path)
                && (text(i, "method") == "ANY" || text(i, "method") == left.method)
        });
        if !implied {
            let source = &left.op["x-otto-source"];
            row.extra.push(format!(
                "{} {} ({}:{})",
                left.method,
                left.path,
                text(source, "file"),
                source["line"]
            ));
        }
    }
    check_run_time(&truth, &api, &mut row.look);
    row
}

/// A path that only exists at run time cannot be read, so the place where it is
/// registered must be listed. Nothing else may be: the projects hold no other
/// riddles.
fn check_run_time(truth: &Value, api: &RepoApi, look: &mut Vec<String>) {
    let mut places: BTreeSet<(&str, u64)> = BTreeSet::new();
    for wanted in list(truth, "runtime_only") {
        let key = format!("{} {}", text(wanted, "method"), text(wanted, "path"));
        let place = (text(wanted, "file"), wanted["line"].as_u64());
        let (file, Some(line)) = place else {
            look.push(format!("truth.json gives no file and line for {key}"));
            continue;
        };
        places.insert((file, line));
        let seen = api
            .needs_look
            .iter()
            .any(|n| n.file == file && u64::from(n.line) == line);
        if !seen {
            look.push(format!("nothing points at {key} ({file}:{line})"));
        }
    }
    for n in &api.needs_look {
        if !places.contains(&(n.file.as_str(), u64::from(n.line))) {
            look.push(format!(
                "points at nothing in the truth: {}:{} {} ({})",
                n.file, n.line, n.text, n.reason
            ));
        }
    }
}

/// Names the truth uses for the parameters of each shape of path, by position.
/// OpenAPI allows one spelling only for paths that differ in names, so the
/// name another route of the same shape gives a position is right as well.
fn path_names(truth: &Value) -> BTreeMap<String, Vec<BTreeSet<String>>> {
    let mut out: BTreeMap<String, Vec<BTreeSet<String>>> = BTreeMap::new();
    for op in list(truth, "operations") {
        let path = text(op, "path");
        let names = names_in(path);
        let slots = out.entry(shape(path)).or_default();
        slots.resize(names.len().max(slots.len()), BTreeSet::new());
        for (slot, name) in slots.iter_mut().zip(names) {
            slot.insert(name.to_owned());
        }
    }
    out
}

struct Sides<'a> {
    truth: &'a Value,
    found: &'a Value,
    names: BTreeMap<String, Vec<BTreeSet<String>>>,
}

impl Sides<'_> {
    fn check(&self, key: &str, truth: &Value, path: &str, op: &Value, row: &mut Row) {
        self.parameters(key, truth, path, op, row);
        self.request(key, truth, op, row);
        self.responses(key, truth, op, row);
        self.login(key, truth, op, &mut row.fields);
    }

    fn parameters(&self, key: &str, truth: &Value, path: &str, op: &Value, row: &mut Row) {
        let Row {
            fields: out, open, ..
        } = row;
        let own = list(op, "parameters");
        let mut known: BTreeSet<(String, String)> = BTreeSet::new();
        let slots = self.names.get(&shape(path));
        let in_path = names_in(path);
        let true_path = names_in(text(truth, "path"));
        for wanted in list(truth, "parameters") {
            let (name, place) = (text(wanted, "name"), text(wanted, "in"));
            let mut reported = name.to_owned();
            if place == "path" {
                let slot = true_path.iter().position(|n| *n == name);
                let Some(found) = slot.and_then(|at| in_path.get(at)) else {
                    out.push(format!("{key}: path parameter {name} is missing"));
                    continue;
                };
                let shared = slot
                    .and_then(|at| slots?.get(at))
                    .is_some_and(|names| names.contains(*found));
                if !shared && wanted["unnamed"] != true {
                    out.push(format!("{key}: path parameter {name} is called {found}"));
                }
                (*found).clone_into(&mut reported);
            }
            let same = |n: &str| {
                if place == "header" {
                    n.eq_ignore_ascii_case(&reported)
                } else {
                    n == reported
                }
            };
            let found = own
                .iter()
                .find(|p| text(p, "in") == place && same(text(p, "name")));
            let Some(found) = found else {
                out.push(format!("{key}: {place} parameter {name} is missing"));
                continue;
            };
            known.insert((place.to_owned(), text(found, "name").to_owned()));
            let required = |p: &Value| p["required"].as_bool().unwrap_or(false);
            if required(wanted) != required(found) {
                out.push(format!(
                    "{key}: {place} parameter {name} is required: {}, found {}",
                    required(wanted),
                    required(found)
                ));
            }
            if let Some(schema) = wanted.get("schema").filter(|s| is_told(s)) {
                let mut a = settle(self.truth, schema);
                let mut b = settle(self.found, &found["schema"]);
                // A parameter is there or not; it cannot be null.
                for side in [&mut a, &mut b] {
                    if let Some(side) = side.as_object_mut() {
                        side.remove("nullable");
                    }
                }
                differ(&format!("{key}: {place} parameter {name}"), &a, &b, out);
            }
        }
        for seen in list(&truth["observed"], "parameters") {
            let (name, place) = (text(seen, "name"), text(seen, "in"));
            let found = own.iter().map(|p| text(p, "name")).zip(own).find(|(n, p)| {
                let same = *n == name || (place == "header" && n.eq_ignore_ascii_case(name));
                same && text(p, "in") == place
            });
            match found {
                Some((own_name, _)) => {
                    known.insert((place.to_owned(), own_name.to_owned()));
                }
                None => note(out, format!("{key}: {place} parameter {name} is missing")),
            }
        }
        // Path parameters are always complete, the others only when declared.
        let all_declared = truth["other_parameters"] == "declared";
        for extra in own {
            let place = (text(extra, "in").to_owned(), text(extra, "name").to_owned());
            if known.contains(&place) {
                continue;
            }
            let what = format!("{key}: {} parameter {}", place.0, place.1);
            if all_declared || place.0 == "path" {
                out.push(format!("{what} is extra"));
            } else {
                open.push(what);
            }
        }
    }

    fn request(&self, key: &str, truth: &Value, op: &Value, row: &mut Row) {
        let what = format!("{key}: request");
        let found = &op["requestBody"];
        // No value at all is "there is no body"; not saying so is another matter.
        let declared = truth.get("request_schema").filter(|w| *w != "unknown");
        if let Some(wanted) = declared {
            self.declared_request(key, wanted, found, &mut row.fields);
        }
        let seen = &truth["observed"]["request"];
        self.observed(&what, seen, &found["content"], false, row);
        if declared.is_none() {
            self.leave_open(&what, &[seen], &found["content"], row);
        }
    }

    fn declared_request(&self, key: &str, wanted: &Value, found: &Value, out: &mut Vec<String>) {
        if wanted.is_null() || !found.is_object() {
            if wanted.is_null() == found.is_object() {
                out.push(format!(
                    "{key}: request body expected {}, found {}",
                    !wanted.is_null(),
                    found.is_object()
                ));
            }
            return;
        }
        let required = |b: &Value| b["required"].as_bool().unwrap_or(false);
        if wanted.get("required").is_some() && required(wanted) != required(found) {
            out.push(format!(
                "{key}: request body is required: {}, found {}",
                required(wanted),
                required(found)
            ));
        }
        let what = format!("{key}: request");
        self.content(&what, &wanted["content"], &found["content"], out);
        for extra in found["content"].as_object().into_iter().flatten() {
            if media(&wanted["content"], extra.0).is_none() {
                out.push(format!("{what} has an extra {}", extra.0));
            }
        }
    }

    /// Every status that was declared or seen must be there with its body.
    /// Others are listed as unproven.
    fn responses(&self, key: &str, truth: &Value, op: &Value, row: &mut Row) {
        let empty = Map::new();
        let found = op["responses"].as_object().unwrap_or(&empty);
        let success_body = &truth["success_body"];
        if is_told(success_body) {
            // The body is known and its status is not: one success must have it.
            let what = format!("{key}: answer to success");
            let mut best: Option<Vec<String>> = None;
            for (_, response) in found.iter().filter(|(s, _)| s.starts_with('2')) {
                let mut wrong = Vec::new();
                self.content(&what, success_body, &response["content"], &mut wrong);
                if best.as_ref().is_none_or(|b| wrong.len() < b.len()) {
                    best = Some(wrong);
                }
            }
            row.fields
                .extend(best.unwrap_or_else(|| vec![format!("{what} is missing")]));
        }
        let declared = &truth["responses"];
        let seen = &truth["observed"]["responses"];
        let told: BTreeSet<&String> = [declared, seen]
            .into_iter()
            .filter_map(Value::as_object)
            .flat_map(Map::keys)
            .collect();
        for status in told {
            let Some(response) = found.get(status) else {
                // An error that was only seen can come from the framework
                // itself, as for a body that is not JSON.
                let is_error = status.starts_with(['4', '5']);
                if is_error && declared.get(status).is_none() {
                    row.open.push(format!("{key}: status {status} was seen"));
                } else {
                    row.fields
                        .push(format!("{key}: status {status} is missing"));
                }
                continue;
            };
            // HTTP allows no body here, whatever type the headers name.
            if matches!(status.as_str(), "204" | "205" | "304") || key.starts_with("HEAD ") {
                continue;
            }
            let what = format!("{key}: answer {status}");
            let content = &response["content"];
            let (declared, seen) = (&declared[status.as_str()], &seen[status.as_str()]);
            self.content(&what, declared, content, &mut row.fields);
            self.observed(&what, seen, content, true, row);
            self.leave_open(&what, &[declared, seen], content, row);
        }
        for status in found.keys() {
            let known = [declared, seen].iter().any(|t| t.get(status).is_some());
            if !known {
                row.unproven.push(format!("{key}: status {status}"));
            }
        }
    }

    /// Compare the declared schemas of a body.
    fn content(&self, what: &str, wanted: &Value, found: &Value, out: &mut Vec<String>) {
        for (mime, schema) in wanted.as_object().into_iter().flatten() {
            let Some(own) = media(found, mime) else {
                note(out, no_media(what, mime, found));
                continue;
            };
            if is_told(schema) {
                let schema = settle(self.truth, schema);
                let own = settle(self.found, &own["schema"]);
                differ(&format!("{what} {mime}"), &schema, &own, out);
            }
        }
    }

    /// Hold what really went over the wire against the schemas.
    fn observed(&self, what: &str, seen: &Value, found: &Value, answer: bool, row: &mut Row) {
        for (mime, shape) in seen.as_object().into_iter().flatten() {
            let Some(own) = media(found, mime) else {
                note(&mut row.fields, no_media(what, mime, found));
                continue;
            };
            // Such a body has no parts, or nothing is known of them.
            if !is_told(shape) {
                continue;
            }
            let mut fit = Fit::new(self.found, answer);
            fit.check(&own["schema"], shape, &format!("{what} {mime}"), 0);
            for wrong in fit.wrong {
                note(&mut row.fields, wrong);
            }
            for open in fit.open {
                note(&mut row.open, open);
            }
        }
    }

    /// List the kinds of body whose schema neither a declaration nor a call
    /// tells. Plain text has no parts, so there the kind is all there is.
    fn leave_open(&self, what: &str, told: &[&Value], found: &Value, row: &mut Row) {
        for (mime, own) in found.as_object().into_iter().flatten() {
            let known: Vec<&Value> = told.iter().filter_map(|t| media(t, mime)).collect();
            let shape = settle(self.found, &own["schema"]);
            let plain_text = shape["type"] == "string" && shape.get("enum").is_none();
            let shown = known.iter().any(|k| is_told(k));
            if !shown && (known.is_empty() || !plain_text) {
                note(&mut row.open, format!("{what} as {mime}"));
            }
        }
    }

    fn login(&self, key: &str, truth: &Value, op: &Value, out: &mut Vec<String>) {
        let Some(required) = truth["auth"]["required"].as_bool() else {
            return;
        };
        let Some(security) = op.get("security").and_then(Value::as_array) else {
            out.push(format!("{key}: login is not known, expected {required}"));
            return;
        };
        let optional = |e: &Value| e.as_object().is_none_or(Map::is_empty);
        let found = !security.is_empty() && !security.iter().any(optional);
        if found != required {
            out.push(format!("{key}: login expected {required}, found {found}"));
            return;
        }
        if !required {
            return;
        }
        let schemes = &self.found["components"]["securitySchemes"];
        let have: BTreeSet<BTreeSet<String>> = security
            .iter()
            .filter_map(Value::as_object)
            .map(|e| e.keys().map(|n| scheme(&schemes[n.as_str()])).collect())
            .collect();
        let declared = list(&truth["auth"], "any_of");
        if !declared.is_empty() {
            let want: BTreeSet<BTreeSet<String>> = declared
                .iter()
                .filter_map(Value::as_object)
                .map(|e| e.values().map(scheme).collect())
                .collect();
            if want != have {
                out.push(format!("{key}: login with {want:?}, found {have:?}"));
            }
        } else if let Some(challenge) = truth["auth"]["challenge"].as_str() {
            let word = challenge.split_whitespace().next().unwrap_or("");
            let word = word.to_lowercase();
            if !have.iter().any(|e| e.contains(&word)) {
                out.push(format!("{key}: login with {word}, found {have:?}"));
            }
        }
    }
}

/// A type of content without its parameters.
fn plain(mime: &str) -> String {
    mime.split(';').next().unwrap_or("").trim().to_lowercase()
}

/// What a body says for a type of content; `*/*` on either side is any.
fn media<'a>(content: &'a Value, mime: &str) -> Option<&'a Value> {
    let all = content.as_object()?;
    let wanted = plain(mime);
    all.iter()
        .find(|(name, _)| plain(name) == wanted)
        .or_else(|| {
            all.iter()
                .find(|(name, _)| wanted == "*/*" || plain(name) == "*/*")
        })
        .map(|(_, value)| value)
}

fn no_media(what: &str, mime: &str, found: &Value) -> String {
    let have: Vec<&String> = found
        .as_object()
        .map_or_else(Vec::new, |f| f.keys().collect());
    format!("{what} has no {mime}, found {have:?}")
}

/// A declaration and a call can show the same thing; it is said once.
fn note(out: &mut Vec<String>, text: String) {
    if !out.contains(&text) {
        out.push(text);
    }
}

/// Holds the shape of a body that really went over the wire against a schema of
/// ours. Every field in it must be in the schema with a matching type. A field
/// that only the schema has is fine, unless it says that every answer has it.
struct Fit<'a> {
    spec: &'a Value,
    /// An answer: a whole number may be one of any kind, since 0.0 is sent as 0,
    /// and a required field has to be there.
    answer: bool,
    /// Inside a body that is sent back as it came. Its fields are only those the
    /// call happened to send, so a schema that names none is right.
    echo: bool,
    wrong: Vec<String>,
    /// Places where the shape or the schema leaves the type out.
    open: Vec<String>,
}

impl<'a> Fit<'a> {
    fn new(spec: &'a Value, answer: bool) -> Self {
        Self {
            spec,
            answer,
            echo: false,
            wrong: Vec::new(),
            open: Vec::new(),
        }
    }

    /// A schema with its references followed and its `allOf` taken apart.
    fn parts(&self, schema: &Value, depth: u8) -> Vec<Value> {
        let unknown = || vec![json!({ "x-otto-unknown": true })];
        if depth > 20 {
            return unknown();
        }
        if let Some(name) = schema["$ref"].as_str() {
            let target = name.strip_prefix('#').and_then(|p| self.spec.pointer(p));
            return target.map_or_else(unknown, |t| self.parts(t, depth + 1));
        }
        let mut own = schema.clone();
        let inner = own.as_object_mut().and_then(|o| o.remove("allOf"));
        let mut out = vec![own];
        for part in inner.iter().filter_map(Value::as_array).flatten() {
            out.extend(self.parts(part, depth + 1));
        }
        out
    }

    fn check(&mut self, schema: &Value, shape: &Value, at: &str, depth: u8) {
        let outer = self.echo;
        self.echo |= self.answer && shape["echo"] == true;
        self.check_shape(schema, shape, at, depth);
        self.echo = outer;
    }

    fn check_shape(&mut self, schema: &Value, shape: &Value, at: &str, depth: u8) {
        if depth > 60 {
            self.wrong
                .push(format!("{at}: nested too deeply to compare"));
            return;
        }
        let mut parts = self.parts(schema, 0);
        let says = [
            "type",
            "properties",
            "items",
            "enum",
            "anyOf",
            "oneOf",
            "additionalProperties",
        ];
        let unknown = parts.iter().any(|p| p["x-otto-unknown"] == true);
        let typed = parts
            .iter()
            .any(|p| says.iter().any(|k| p.get(k).is_some()));
        let kind = text(shape, "type");
        // A handler that hands a whole body on shows none of its fields.
        let bare = !self.answer
            && kind == "object"
            && shape["properties"].as_object().is_none_or(Map::is_empty);
        if unknown && !kind.is_empty() && !bare && !self.echo {
            self.wrong
                .push(format!("{at}: the type is not known, seen {kind}"));
            return;
        }
        if unknown || !typed {
            self.open.push(format!("{at} takes anything"));
            return;
        }
        for i in 0..parts.len() {
            for key in ["anyOf", "oneOf"] {
                let choices = parts[i].as_object_mut().and_then(|p| p.remove(key));
                if let Some(Value::Array(choices)) = choices {
                    self.check_choices(&parts, &choices, shape, at, depth);
                    return;
                }
            }
        }
        if shape["nullable"] == true && !parts.iter().any(|p| p["nullable"] == true) {
            self.wrong.push(format!("{at}: null was seen"));
        }
        if kind.is_empty() {
            self.open.push(format!("{at}: the type was not seen"));
            return;
        }
        if let Some(part) = parts.iter().find(|p| !self.takes(p, shape)) {
            let own = (text(part, "type"), text(part, "format"));
            self.wrong.push(format!(
                "{at}: expected {kind} {}, found {} {}",
                text(shape, "format"),
                own.0,
                own.1
            ));
            return;
        }
        if kind == "array" {
            let place = format!("{at}[]");
            match parts.iter().find_map(|p| p.get("items")) {
                Some(items) => self.check(items, &shape["items"], &place, depth + 1),
                None => self.open.push(format!("{place} takes anything")),
            }
        } else if bare {
            self.open.push(format!("{at}: the fields were not seen"));
        } else if self.echo && kind == "object" && !parts.iter().any(names_fields) {
            self.open.push(format!("{at} takes any field"));
        } else if kind == "object" {
            self.check_fields(&parts, shape, at, depth);
        }
    }

    /// One of the alternatives must take the shape; the closest one is named.
    fn check_choices(
        &mut self,
        parts: &[Value],
        choices: &[Value],
        shape: &Value,
        at: &str,
        depth: u8,
    ) {
        let mut best: Option<Self> = None;
        for choice in choices {
            let mut all = parts.to_vec();
            all.push(choice.clone());
            let mut fit = Self::new(self.spec, self.answer);
            fit.echo = self.echo;
            fit.check(&json!({ "allOf": all }), shape, at, depth + 1);
            if best
                .as_ref()
                .is_none_or(|b| fit.wrong.len() < b.wrong.len())
            {
                best = Some(fit);
            }
        }
        if let Some(best) = best {
            self.wrong.extend(best.wrong);
            self.open.extend(best.open);
        }
    }

    fn check_fields(&mut self, parts: &[Value], shape: &Value, at: &str, depth: u8) {
        for (name, inner) in shape["properties"].as_object().into_iter().flatten() {
            let place = format!("{at} {name}");
            let known = parts.iter().find_map(|p| p["properties"].get(name));
            let others = || parts.iter().find_map(|p| p.get("additionalProperties"));
            match known.or_else(others) {
                Some(Value::Bool(true)) => self.open.push(format!("{at} takes any field")),
                Some(schema) if schema.is_object() => {
                    self.check(schema, inner, &place, depth + 1);
                }
                _ => self.wrong.push(format!("{place}: seen, not in the schema")),
            }
        }
        if !self.answer {
            return;
        }
        for part in parts {
            for name in list(part, "required").iter().filter_map(Value::as_str) {
                if shape["properties"].get(name).is_none() {
                    self.wrong
                        .push(format!("{at} {name}: required, but the answer has none"));
                }
            }
        }
    }

    /// Whether one part of a schema allows the type of a shape.
    fn takes(&self, part: &Value, shape: &Value) -> bool {
        let implied = if part.get("properties").is_some() {
            "object"
        } else {
            ""
        };
        let own = part["type"].as_str().unwrap_or(implied);
        let kind = text(shape, "type");
        let same =
            own.is_empty() || own == kind || (self.answer && own == "number" && kind == "integer");
        // Only a file is told apart from other text.
        let file = |v: &Value| v["format"] == "binary";
        same && (own != "string" || file(part) == file(shape))
    }
}

/// Whether a schema says anything about the fields of an object.
fn names_fields(part: &Value) -> bool {
    let says = |key: &str| part[key].as_object().is_some_and(|o| !o.is_empty());
    says("properties") || says("additionalProperties")
}

/// How a login travels. OAuth and OpenID Connect end in a bearer token on the
/// request, so all three are the same to a caller.
fn scheme(value: &Value) -> String {
    match text(value, "type") {
        "http" => text(value, "scheme").to_lowercase(),
        "oauth2" | "openIdConnect" => "bearer".to_owned(),
        _ => format!(
            "{} {}",
            text(value, "in"),
            text(value, "name").to_lowercase()
        ),
    }
}

/// Bring a schema to the form in which two are compared. This is the only place
/// where a difference is called a matter of taste, for every project alike:
///
/// - names of shared types: references are followed, a type inside itself is
///   written as the number of levels up;
/// - the size of a number (`int32`, `int64`, `double`), and a number that a
///   framework also takes as text (`[integer, string]`);
/// - texts, examples, defaults, extensions and limits such as `minimum` or
///   `pattern`: they are not the type;
/// - OpenAPI 3.1 against 3.0: `null` among the types is `nullable`, and `const`
///   is an `enum` of one;
/// - alternatives that only list values of one type are one `enum` (`one_enum`);
/// - `allOf` is one object, the order of alternatives, enum values and required
///   names does not count, and an object that is open is the same as one that
///   does not say so.
fn settle(spec: &Value, schema: &Value) -> Value {
    settle_at(spec, schema, &mut Vec::new())
}

fn settle_at(spec: &Value, schema: &Value, above: &mut Vec<String>) -> Value {
    let Some(node) = schema.as_object() else {
        return json!({});
    };
    if let Some(name) = node.get("$ref").and_then(Value::as_str) {
        if let Some(at) = above.iter().rev().position(|n| n == name) {
            return json!({ "levels up": at });
        }
        let target = name
            .strip_prefix('#')
            .and_then(|p| spec.pointer(p))
            .cloned()
            .unwrap_or_else(|| json!({ "x-otto-unknown": true }));
        above.push(name.to_owned());
        let out = settle_at(spec, &target, above);
        above.pop();
        return out;
    }
    let mut out = Map::new();
    if node.get("x-otto-unknown") == Some(&json!(true)) {
        out.insert("unknown".to_owned(), json!(true));
    }
    let mut nullable = node.get("nullable") == Some(&json!(true));

    // Types.
    let mut types: Vec<&str> = match &schema["type"] {
        Value::String(one) => vec![one],
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    nullable |= types.contains(&"null");
    types.retain(|t| *t != "null");
    if types.iter().any(|t| matches!(*t, "integer" | "number")) {
        types.retain(|t| *t != "string");
    }
    if types.is_empty() && node.contains_key("properties") {
        types.push("object");
    }
    types.sort_unstable();
    if !types.is_empty() {
        out.insert("type".to_owned(), json!(types.join(" or ")));
    }
    if types == ["string"] {
        if let Some(format) = node.get("format") {
            out.insert("format".to_owned(), format.clone());
        }
    }
    let values = match (node.get("enum"), node.get("const")) {
        (Some(Value::Array(values)), _) => values.clone(),
        (_, Some(one)) => vec![one.clone()],
        _ => Vec::new(),
    };
    if !values.is_empty() {
        nullable |= values.contains(&Value::Null);
        let mut values: Vec<String> = values
            .iter()
            .filter(|v| !v.is_null())
            .map(Value::to_string)
            .collect();
        values.sort();
        out.insert("enum".to_owned(), json!(values));
    }

    // Parts.
    if let Some(items) = node.get("items") {
        out.insert("items".to_owned(), settle_at(spec, items, above));
    }
    let mut properties = Map::new();
    for (name, inner) in schema["properties"].as_object().into_iter().flatten() {
        properties.insert(name.clone(), settle_at(spec, inner, above));
    }
    let mut required: BTreeSet<String> = list(schema, "required")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for part in list(schema, "allOf") {
        let Value::Object(part) = settle_at(spec, part, above) else {
            continue;
        };
        for (key, value) in part {
            match (key.as_str(), value) {
                ("properties", Value::Object(more)) => properties.extend(more),
                ("required", Value::Array(more)) => {
                    required.extend(more.iter().filter_map(Value::as_str).map(str::to_owned));
                }
                ("nullable", _) => nullable = true,
                (_, value) => {
                    out.entry(key).or_insert(value);
                }
            }
        }
    }
    if !properties.is_empty() {
        out.insert("properties".to_owned(), Value::Object(properties));
    }
    if !required.is_empty() {
        out.insert("required".to_owned(), json!(required));
    }
    if let Some(open) = node.get("additionalProperties").filter(|a| a.is_object()) {
        let values = settle_at(spec, open, above);
        if values != json!({}) {
            out.insert("values".to_owned(), values);
        }
    }

    // Alternatives.
    let kinds = bare_types(schema).filter(|_| !out.contains_key("type"));
    let listed = one_enum(schema).filter(|(kind, _)| {
        !out.contains_key("enum") && out.get("type").is_none_or(|own| own == kind)
    });
    let mut choices: Vec<Value> = Vec::new();
    let alternatives = list(schema, "anyOf").iter().chain(list(schema, "oneOf"));
    for choice in alternatives.filter(|_| listed.is_none()) {
        if choice["type"] == "null" {
            nullable = true;
            continue;
        }
        if kinds.is_some() {
            continue;
        }
        let choice = settle_at(spec, choice, above);
        if !choices.contains(&choice) {
            choices.push(choice);
        }
    }
    if choices.len() == 1 {
        if let Some(Value::Object(only)) = choices.pop() {
            for (key, value) in only {
                out.entry(key).or_insert(value);
            }
        }
    } else if !choices.is_empty() {
        choices.sort_by_key(Value::to_string);
        out.insert("any of".to_owned(), Value::Array(choices));
    }
    if let Some((kind, values)) = listed {
        out.insert("type".to_owned(), json!(kind));
        out.insert("enum".to_owned(), json!(values));
    }
    if let Some(kinds) = kinds {
        out.insert("type".to_owned(), json!(kinds.join(" or ")));
    }
    // A format may stand beside the alternatives instead of beside the type.
    if types.is_empty() && out.get("type") == Some(&json!("string")) {
        if let Some(format) = node.get("format") {
            out.entry("format").or_insert(format.clone());
        }
    }
    if nullable && !out.is_empty() {
        out.insert("nullable".to_owned(), json!(true));
    }
    Value::Object(out)
}

/// The type and the sorted values of alternatives that accept the same as one
/// `enum`: every member has the same type, an `enum` or a `const`, and no other
/// keyword. `oneOf` refuses a value that fits two members, so there no value
/// may occur twice.
fn one_enum(schema: &Value) -> Option<(String, Vec<String>)> {
    let (members, only_one) = match (list(schema, "anyOf"), list(schema, "oneOf")) {
        ([], members) => (members, true),
        (members, []) => (members, false),
        _ => return None,
    };
    let kind = members.first()?["type"].as_str()?;
    let mut values: Vec<&Value> = Vec::new();
    for member in members {
        let node = member.as_object()?;
        if node.len() != 2 || member["type"] != kind {
            return None;
        }
        let own = match (node.get("enum"), node.get("const")) {
            (Some(Value::Array(own)), None) => own.as_slice(),
            (None, Some(own)) => std::slice::from_ref(own),
            _ => return None,
        };
        for value in own {
            // 1 and 1.0 are the same value.
            let known = values
                .iter()
                .any(|v| *v == value || v.is_number() && v.as_f64() == value.as_f64());
            if value.is_null() || known && only_one {
                return None;
            }
            if !known {
                values.push(value);
            }
        }
    }
    let mut values: Vec<String> = values.into_iter().map(Value::to_string).collect();
    values.sort();
    (!values.is_empty()).then(|| (kind.to_owned(), values))
}

/// The sorted types of alternatives that accept the same as a list of types,
/// which OpenAPI 3.0 cannot write: every member is one type and nothing else
/// (an array may have the `items: {}` that 3.0 asks for), and no type occurs
/// twice. An integer is a number too, so `oneOf` with both is left alone.
fn bare_types(schema: &Value) -> Option<Vec<&str>> {
    let (members, only_one) = match (list(schema, "anyOf"), list(schema, "oneOf")) {
        ([], members) => (members, true),
        (members, []) => (members, false),
        _ => return None,
    };
    let mut kinds: Vec<&str> = Vec::new();
    for member in members {
        let kind = member["type"].as_str()?;
        let bare = member.as_object()?.iter().all(|(key, value)| {
            key == "type" || key == "items" && kind == "array" && *value == json!({})
        });
        if !bare || kinds.contains(&kind) {
            return None;
        }
        kinds.push(kind);
    }
    if only_one && kinds.contains(&"integer") && kinds.contains(&"number") {
        return None;
    }
    kinds.retain(|kind| *kind != "null");
    kinds.sort_unstable();
    (kinds.len() > 1).then_some(kinds)
}

/// Say where two settled schemas part, at the deepest place.
fn differ(at: &str, wanted: &Value, found: &Value, out: &mut Vec<String>) {
    if wanted == found {
        return;
    }
    let (Some(a), Some(b)) = (wanted.as_object(), found.as_object()) else {
        out.push(format!("{at}: expected {wanted}, found {found}"));
        return;
    };
    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for key in keys {
        let place = if key == "properties" || key == "items" {
            at.to_owned()
        } else {
            format!("{at} {key}")
        };
        match (a.get(key), b.get(key)) {
            (Some(x), Some(y)) => differ(&place, x, y, out),
            (Some(x), None) => out.push(format!("{at}: {key} {x} is missing")),
            (None, Some(y)) => out.push(format!("{at}: {key} {y} is extra")),
            (None, None) => {}
        }
    }
}

#[test]
fn only_matters_of_taste_are_settled() {
    let spec = json!({ "components": { "schemas": {
        "Tree": { "type": "object", "properties": {
            "size": { "type": "integer", "format": "int64", "minimum": 0 },
            "next": { "$ref": "#/components/schemas/Tree" },
        }},
    }}});
    let other = json!({ "components": { "schemas": {
        "Plant": { "title": "Plant", "properties": {
            "size": { "type": ["string", "integer"], "format": "int32" },
            "next": { "$ref": "#/components/schemas/Plant" },
        }},
    }}});
    let tree = settle(&spec, &json!({ "$ref": "#/components/schemas/Tree" }));
    let plant = settle(&other, &json!({ "$ref": "#/components/schemas/Plant" }));
    assert_eq!(tree, plant);

    let same = |a: Value, b: Value| settle(&spec, &a) == settle(&spec, &b);
    assert!(same(
        json!({ "anyOf": [{ "type": "string" }, { "type": "null" }] }),
        json!({ "type": "string", "nullable": true })
    ));
    assert!(!same(
        json!({ "type": "string" }),
        json!({ "type": "integer" })
    ));
    assert!(!same(
        json!({ "type": "string", "format": "uuid" }),
        json!({ "type": "string" })
    ));
    assert!(!same(
        json!({ "type": "string" }),
        json!({ "type": "string", "nullable": true })
    ));
    assert!(!same(json!({}), json!({ "x-otto-unknown": true })));
    let mut out = Vec::new();
    let wrong = json!({ "type": "object", "properties": { "size": { "type": "string" } } });
    differ("Tree", &tree, &settle(&spec, &wrong), &mut out);
    assert_eq!(out.len(), 2, "{out:?}");
}

#[test]
fn alternatives_that_only_list_values_are_one_enum() {
    let same = |a: Value, b: Value| settle(&json!({}), &a) == settle(&json!({}), &b);
    let word = |values: Value| json!({ "type": "string", "enum": values });
    let both = word(json!(["guest", "admin"]));
    for key in ["anyOf", "oneOf"] {
        let one = json!({ "type": "string", "const": "admin" });
        assert!(same(
            json!({ key: [one, word(json!(["guest"]))] }),
            both.clone()
        ));
        assert!(!same(
            json!({ key: [one, word(json!(["owner"]))] }),
            both.clone()
        ));
        // Another keyword.
        for (name, value) in [
            ("format", json!("uuid")),
            ("pattern", json!("^a")),
            ("maxLength", json!(3)),
            ("nullable", json!(true)),
            ("description", json!("may delete others")),
        ] {
            let mut more = one.clone();
            more[name] = value;
            assert!(!same(
                json!({ key: [more, word(json!(["guest"]))] }),
                both.clone()
            ));
        }
        // Another type, or no values.
        let number = json!({ "type": "integer", "enum": [1] });
        let mixed = json!({ key: [one, number] });
        assert!(!same(mixed.clone(), word(json!(["admin", 1]))));
        assert!(!same(mixed, word(json!(["admin"]))));
        assert!(!same(
            json!({ key: [one, { "type": "string" }] }),
            word(json!(["admin"]))
        ));
    }
    // A value that fits two members is refused by oneOf only.
    let twice = json!([word(json!(["guest", "admin"])), word(json!(["admin"]))]);
    assert!(same(json!({ "anyOf": twice }), both.clone()));
    assert!(!same(json!({ "oneOf": twice }), both));
    let numbers = json!([{ "type": "number", "const": 1 }, { "type": "number", "const": 1.0 }]);
    assert!(settle(&json!({}), &json!({ "oneOf": numbers }))
        .get("any of")
        .is_some());
}

#[test]
fn alternatives_of_bare_types_are_a_list_of_types() {
    let same = |a: Value, b: Value| settle(&json!({}), &a) == settle(&json!({}), &b);
    let kind = |kind: &str| json!({ "type": kind });
    let any_list = json!({ "type": "array", "items": {} });
    let listed = json!({ "type": ["null", "object", "array"], "additionalProperties": {} });
    for key in ["anyOf", "oneOf"] {
        assert!(same(
            json!({ key: [kind("object"), any_list], "nullable": true }),
            listed.clone()
        ));
        assert!(same(
            json!({ key: [any_list, kind("null"), kind("object")] }),
            listed.clone()
        ));
        // Without null, with one type less, or with a type of the items.
        assert!(!same(
            json!({ key: [kind("object"), any_list] }),
            listed.clone()
        ));
        assert!(!same(
            json!({ key: [kind("object"), kind("null")] }),
            listed.clone()
        ));
        let texts = json!({ "type": "array", "items": { "type": "string" } });
        assert!(!same(
            json!({ key: [kind("object"), texts], "nullable": true }),
            listed.clone()
        ));
        // A text beside a number stays, it is not a matter of taste here.
        assert!(!same(
            json!({ key: [kind("string"), kind("integer")] }),
            kind("integer")
        ));
    }
    let numbers = json!([kind("integer"), kind("number")]);
    assert!(!same(
        json!({ "oneOf": numbers }),
        json!({ "anyOf": numbers })
    ));
}

#[test]
fn a_format_beside_alternatives_is_kept() {
    let same = |a: Value, b: Value| settle(&json!({}), &a) == settle(&json!({}), &b);
    let secret =
        json!({ "anyOf": [{ "type": "string" }, { "type": "null" }], "format": "password" });
    let own = |format: &str| json!({ "type": "string", "nullable": true, "format": format });
    assert!(same(secret.clone(), own("password")));
    assert!(!same(secret.clone(), own("uuid")));
    assert!(!same(secret, json!({ "type": "string", "nullable": true })));
}

#[test]
fn a_seen_body_must_fit_the_schema() {
    let spec = json!({ "components": { "schemas": {
        "Pot": { "type": "object", "required": ["id"], "properties": {
            "id": { "type": "integer", "format": "int64" },
            "weight": { "type": "number" },
            "photo": { "type": "string", "format": "binary" },
            "inner": { "allOf": [{ "$ref": "#/components/schemas/Pot" }], "nullable": true },
            "marks": { "type": "array", "items": { "type": "string" } },
            "sizes": { "type": "object", "additionalProperties": { "type": "number" } },
            "extra": { "type": "object", "additionalProperties": true },
            "odd": { "x-otto-unknown": true },
            "either": { "oneOf": [{ "type": "string" }, { "type": "boolean" }] },
        }},
    }}});
    let fit = |properties: Value, answer: bool| {
        let mut fit = Fit::new(&spec, answer);
        let shape = json!({ "type": "object", "properties": properties });
        fit.check(
            &json!({ "$ref": "#/components/schemas/Pot" }),
            &shape,
            "pot",
            0,
        );
        (fit.wrong.len(), fit.open.len())
    };
    let kind = |name: &str| json!({ "type": name });
    let id = kind("integer");
    let full = json!({
        "id": id, "weight": kind("integer"), "photo": { "type": "string", "format": "binary" },
        "inner": { "type": "object", "nullable": true, "properties": { "id": id } },
        "marks": { "type": "array", "items": kind("string") },
        "sizes": { "type": "object", "properties": { "rim": kind("number") } },
        "either": kind("boolean"),
    });
    assert_eq!(fit(full.clone(), true), (0, 0));
    // In a request a whole number is told from others.
    assert_eq!(fit(full, false), (1, 0));
    // Fields that were not seen are fine, but an answer has the required ones.
    assert_eq!(fit(json!({ "id": id }), true), (0, 0));
    assert_eq!(fit(json!({}), false), (0, 1));
    let odd = json!({ "id": id, "odd": { "type": "object", "properties": {} } });
    assert_eq!(fit(odd.clone(), false), (0, 1));
    assert_eq!(fit(odd, true), (1, 0));
    assert_eq!(fit(json!({}), true), (1, 0));
    for (name, wrong) in [
        ("id", kind("string")),
        ("id", kind("number")),
        ("id", json!({ "type": "integer", "nullable": true })),
        ("unheard", kind("string")),
        ("photo", kind("string")),
        ("marks", kind("string")),
        (
            "marks",
            json!({ "type": "array", "items": kind("integer") }),
        ),
        (
            "sizes",
            json!({ "type": "object", "properties": { "rim": kind("string") } }),
        ),
        ("odd", kind("string")),
        ("either", kind("integer")),
    ] {
        let mut shape = json!({ "id": id });
        shape[name] = wrong;
        assert_eq!(fit(shape.clone(), true), (1, 0), "{shape}");
    }
    // What is sent back as it came may stay unknown, at any depth.
    let echo = |schema: Value, mark: bool| {
        let mut fit = Fit::new(&spec, true);
        let fields = json!({ "a": kind("string") });
        let shape = json!({ "type": "object", "properties": fields, "echo": mark });
        fit.check(&schema, &shape, "echo", 0);
        (fit.wrong.len(), fit.open.len())
    };
    let unknown = json!({ "x-otto-unknown": true });
    for schema in [
        unknown.clone(),
        json!({ "type": "object" }),
        json!({ "type": "object", "properties": { "a": unknown } }),
    ] {
        assert_eq!(echo(schema.clone(), true), (0, 1), "{schema}");
        assert_eq!(echo(schema.clone(), false), (1, 0), "{schema}");
    }
    // A field that the schema names still has to be right.
    for wrong in [
        json!({ "type": "string" }),
        json!({ "type": "object", "properties": { "a": kind("integer") } }),
        json!({ "type": "object", "properties": { "b": kind("string") } }),
    ] {
        assert_eq!(echo(wrong.clone(), true), (1, 0), "{wrong}");
    }
    // Seen without a type, or in a field that takes anything: nobody knows.
    assert_eq!(fit(json!({ "id": {} }), true), (0, 1));
    let extra = json!({ "type": "object", "properties": { "x": kind("string") } });
    assert_eq!(fit(json!({ "id": id, "extra": extra }), true), (0, 1));
}
