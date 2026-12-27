//! JavaScript/TypeScript: request handlers that do expensive work without a rate limit.
//!
//! The limiter often sits in another file than the handler, so the whole project is read first.
//! Every file gives its routes, handlers and limiters, and only then is each handler judged.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use globset::GlobSet;
use tree_sitter::Node;

use super::eval::SinkObservation;
use super::polyglot::{parse_poly, PolyLang};
use super::VerifyOptions;

/// More than this for one project is noise. What is worth fixing first is kept.
const MAX_ALERTS: usize = 25;
/// Stands in a set of names for everything that speaks of a rate limit.
const LIMITED: &str = "429";
const SCRIPTS: &[&str] = &[".js", ".mjs", ".cjs", ".ts", ".mts", ".cts"];
const METHODS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "del", "all", "head", "options",
];
const SERVERS: &[&str] = &[
    "express",
    "express-promise-router",
    "fastify",
    "koa",
    "koa-router",
    "@koa/router",
    "hono",
    "connect",
    "polka",
    "restify",
];
/// Folders with code that no visitor of the running server reaches.
const TOOLING: &[&str] = &[
    "test",
    "tests",
    "__tests__",
    "spec",
    "e2e",
    "cypress",
    "script",
    "scripts",
    "tools",
    "bench",
    "benchmark",
    "benchmarks",
    "example",
    "examples",
    "demo",
    "demos",
    "docs",
    "fixtures",
    "mocks",
    "__mocks__",
    "dev",
    "node_modules",
    "vendor",
    "public",
    "static",
];
/// Names too common to stand for one limiter in the whole project.
const COMMON: &[&str] = &[
    "all",
    "api",
    "app",
    "client",
    "config",
    "create",
    "ctx",
    "data",
    "db",
    "default",
    "delete",
    "err",
    "error",
    "exports",
    "express",
    "fastify",
    "get",
    "handle",
    "handler",
    "head",
    "index",
    "init",
    "main",
    "middleware",
    "module",
    "next",
    "ok",
    "options",
    "patch",
    "post",
    "put",
    "redis",
    "register",
    "req",
    "request",
    "res",
    "response",
    "result",
    "router",
    "routes",
    "run",
    "server",
    "settings",
    "setup",
    "start",
    "status",
    "success",
    "update",
    "use",
];

/// What a handler spends time on, the most useful to limit first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Work {
    Login,
    /// A login route in a file where another one has a limiter.
    OtherLogin,
    Upload,
    Process,
    Hash,
    Media,
    Files,
    Database,
}

impl Work {
    fn message(self) -> &'static str {
        match self {
            Self::Login => "This login, sign-up or password handler has no rate limit, so passwords and codes can be guessed at full speed.",
            Self::OtherLogin => "Another login route in this file has a rate limit. This one has none, so logins can be tried here at full speed.",
            Self::Upload => "This handler takes file uploads without a rate limit, so one client can fill the disk or keep the server busy.",
            Self::Process => "This handler starts a process for every request without a rate limit, so one client can use up the server.",
            Self::Hash => "This handler hashes a password for every request without a rate limit, so one client can keep the CPU busy.",
            Self::Media => "This handler processes images, documents or archives without a rate limit, so one client can use up the server.",
            Self::Files => "This handler reads or writes files for every request without a rate limit, so one client can keep the disk busy.",
            Self::Database => "This handler queries the database for every request without a rate limit, so one client can keep it busy.",
        }
    }
}

/// What a handler does with a password or code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Credentials {
    Untouched,
    /// It calls something like `register` or `resetPassword`.
    Handled,
    /// It compares a password.
    Checked,
}

/// One call that ties handlers or middleware to a path.
#[derive(Debug, Default)]
struct Route {
    /// `router` of `router.post(…)`; empty for a helper such as `addRoute(router, '/x', …)`.
    receiver: String,
    /// `None` when there is no path or it is not a literal.
    path: Option<String>,
    /// In upper case; `None` when any or unknown.
    method: Option<String>,
    /// `use` and the like, which add middleware or another router.
    mounts: bool,
    /// Names given to the call, and functions an inline handler passes the request to.
    refs: HashSet<String>,
    /// Every name in the call, also inside inline functions.
    names: HashSet<String>,
    /// Modules required inside the call.
    modules: Vec<String>,
    line: u64,
    /// It checks a login through a library such as Passport, not only the token of a session.
    logs_in: bool,
}

#[derive(Debug)]
struct Handler {
    line: u64,
    name: String,
    /// The function is all that its file exports.
    is_module: bool,
    /// The route it is written in.
    route: Option<usize>,
    work: Option<Work>,
    credentials: Credentials,
    names: HashSet<String>,
}

#[derive(Debug, Default)]
struct FileFacts {
    rel: String,
    routes: Vec<Route>,
    handlers: Vec<Handler>,
    /// Names of all functions that take a request, whether or not they do much.
    handler_names: Vec<String>,
    limiters: HashSet<String>,
    /// Variables and the names in their value.
    aliases: Vec<(String, HashSet<String>)>,
    /// Name -> module.
    imports: HashMap<String, String>,
    /// Variables that hold a router rather than the app.
    routers: HashSet<String>,
    /// A Next.js middleware that limits requests before any route runs.
    limits_all: bool,
    /// Line of the first Express app that this file makes without helmet.
    express_app: Option<u64>,
    /// The file deals with the header that names Express.
    knows_express_header: bool,
}

/// The handlers without a rate limit by file. `files` are the files of this scan; a scan of a few
/// files still reads the others, because a limiter may be there.
pub(super) fn missing_limits(
    root: &Path,
    files: &[(String, PathBuf)],
    opts: &VerifyOptions<'_>,
    excludes: Option<&GlobSet>,
) -> HashMap<String, Vec<SinkObservation>> {
    let mut found: HashMap<String, Vec<SinkObservation>> = HashMap::new();
    if !files.iter().any(|(rel, _)| is_server_script(rel)) {
        return found;
    }
    let everything = opts
        .selected_files
        .map(|_| super::collect_target_files(root, None, None, excludes, opts.cancel));
    let scripts: Vec<&(String, PathBuf)> = everything
        .as_deref()
        .unwrap_or(files)
        .iter()
        .filter(|(rel, _)| is_server_script(rel))
        .collect();
    for (rel, line) in open_graphql(&scripts, opts) {
        found.entry(rel).or_default().push(SinkObservation {
            line,
            cwe: "CWE-770",
            rule_id: "otto.verifier.js.graphql-no-depth-limit",
            message: "This GraphQL server limits neither the depth nor the cost of a query, so one nested query can keep it busy.",
        });
    }
    let serves = scripts.iter().any(|(rel, path)| {
        !super::is_cancelled(opts.cancel)
            && (next_path(rel).is_some() || read(path).is_some_and(|s| imports_server(&s)))
    });
    if !serves {
        return found;
    }
    let facts = read_scripts(&scripts, opts);
    if !facts.iter().any(|file| file.knows_express_header) {
        for file in &facts {
            let Some(line) = file.express_app else {
                continue;
            };
            found.entry(file.rel.clone()).or_default().push(SinkObservation {
                line,
                cwe: "CWE-200",
                rule_id: "otto.verifier.js.express-names-itself",
                message: "Every answer of this app says that it runs on Express, which helps others pick an attack that fits.",
            });
        }
    }
    let Some(project) = Project::new(facts).filter(|_| !super::is_cancelled(opts.cancel)) else {
        return found;
    };
    for (work, rel, line) in project.unlimited() {
        found.entry(rel).or_default().push(SinkObservation {
            line,
            cwe: "CWE-799",
            rule_id: "otto.verifier.js.missing-rate-limit",
            message: work.message(),
        });
    }
    found
}

fn is_server_script(rel: &str) -> bool {
    let rel = rel.to_ascii_lowercase();
    let mut folders: Vec<&str> = rel.split('/').collect();
    let file = folders.pop().unwrap_or("");
    SCRIPTS.iter().any(|ext| file.ends_with(*ext))
        && !folders.iter().any(|folder| TOOLING.contains(folder))
        && ![
            ".config.",
            ".test.",
            ".spec.",
            ".min.",
            ".d.",
            "dev-server",
            "devserver",
            "gulpfile",
            "gruntfile",
            "webpack",
        ]
        .iter()
        .any(|part| file.contains(part))
}

fn read(path: &Path) -> Option<String> {
    let size = std::fs::metadata(path).ok()?.len();
    if size > super::MAX_SOURCE_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn imports_server(source: &str) -> bool {
    SERVERS.iter().any(|name| {
        ['\'', '"'].iter().any(|q| {
            source.contains(&format!("from {q}{name}{q}"))
                || source.contains(&format!("require({q}{name}{q})"))
        })
    })
}

/// Calls that start a GraphQL server.
const GRAPHQL_SERVERS: &[&str] = &[
    "new ApolloServer(",
    "createYoga(",
    "graphqlHTTP(",
    "GraphQLModule.forRoot(",
    "GraphQLModule.forRootAsync(",
    "GraphQLModule.forRoot<",
];

/// The GraphQL servers of a project in which no file that speaks of GraphQL limits a query.
fn open_graphql(scripts: &[&(String, PathBuf)], opts: &VerifyOptions<'_>) -> Vec<(String, u64)> {
    let mut servers = Vec::new();
    for (rel, path) in scripts {
        if super::is_cancelled(opts.cancel) {
            return Vec::new();
        }
        let Some(source) = read(path) else { continue };
        let lower = source.to_ascii_lowercase();
        if !contains_any(&lower, &["graphql", "apollo"]) {
            continue;
        }
        if limits_queries(&lower) {
            return Vec::new();
        }
        let line = source.lines().position(|line| {
            let code = line.trim_start();
            !code.starts_with(['/', '*']) && contains_any(code, GRAPHQL_SERVERS)
        });
        servers.extend(line.map(|line| (rel.clone(), line as u64 + 1)));
    }
    servers
}

/// A depth or cost limit, or a server that only answers queries it knows.
fn limits_queries(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "depthlimit",
            "depth-limit",
            "depth_limit",
            "maxdepth",
            "querydepth",
            "complexity",
            "costlimit",
            "cost-limit",
            "maxcost",
            "querycost",
            "cost-analysis",
            "armor",
            "persistedoperations",
            "persisted-operations",
            "onlypersisted",
        ],
    )
}

fn read_scripts(scripts: &[&(String, PathBuf)], opts: &VerifyOptions<'_>) -> Vec<FileFacts> {
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(8);
    let cancel = opts.cancel;
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for chunk in scripts.chunks(scripts.len().div_ceil(workers).max(1)) {
            handles.push(scope.spawn(move || {
                let mut facts = Vec::new();
                for (rel, path) in chunk {
                    if super::is_cancelled(cancel) {
                        break;
                    }
                    facts.extend(read(path).and_then(|source| read_facts(rel, &source)));
                }
                facts
            }));
        }
        let mut all = Vec::new();
        for handle in handles {
            all.extend(handle.join().unwrap_or_default());
        }
        all
    })
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or("")
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition"
            | "generator_function"
            | "generator_function_declaration"
    )
}

fn children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() != "comment" {
            found.push(child);
        }
    }
    found
}

/// `root` and the nodes under it in source order, with or without the insides of functions.
fn walk(root: Node<'_>, into_functions: bool) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        found.push(node);
        if into_functions || !is_function(node.kind()) {
            stack.extend(children(node).into_iter().rev());
        }
    }
    found
}

/// Letters and digits only, in lower case.
fn plain(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn contains_any(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| text.contains(word))
}

fn speaks_of_limit(name: &str) -> bool {
    let name = plain(name).replace("delimiter", "");
    contains_any(
        &name,
        &[
            "ratelimit",
            "limiter",
            "throttl",
            "slowdown",
            "bruteforce",
            "expressbrute",
            "toomany",
            "attemptlimit",
            "loginattempt",
            "failedattempt",
            "lockout",
        ],
    )
}

fn names_in(root: Node<'_>, source: &str, into_functions: bool) -> HashSet<String> {
    let mut names = HashSet::new();
    for node in walk(root, into_functions) {
        let name = text(node, source);
        match node.kind() {
            "identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern" => {
                if speaks_of_limit(name) {
                    names.insert(LIMITED.to_owned());
                }
                names.insert(name.to_owned());
            }
            "number" if name == LIMITED => {
                names.insert(LIMITED.to_owned());
            }
            _ => {}
        }
    }
    names
}

/// The variables in `root`.
fn variables<'s>(root: Node<'_>, source: &'s str) -> Vec<&'s str> {
    walk(root, true)
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind(),
                "identifier"
                    | "shorthand_property_identifier"
                    | "shorthand_property_identifier_pattern"
            )
        })
        .map(|node| text(node, source))
        .collect()
}

/// `["findOne", "user", "prisma"]` of `prisma.user.findOne`. Calls on the way are looked through.
fn segments<'s>(callee: Node<'_>, source: &'s str) -> Vec<&'s str> {
    let mut found = Vec::new();
    let mut at = Some(callee);
    while let Some(node) = at {
        at = match node.kind() {
            "member_expression" => {
                found.extend(
                    node.child_by_field_name("property")
                        .map(|property| text(property, source)),
                );
                node.child_by_field_name("object")
            }
            "call_expression" => node.child_by_field_name("function"),
            "new_expression" => node.child_by_field_name("constructor"),
            "subscript_expression" => node.child_by_field_name("object"),
            "non_null_expression"
            | "parenthesized_expression"
            | "await_expression"
            | "as_expression" => node.named_child(0),
            "identifier" | "property_identifier" | "this" => {
                found.push(text(node, source));
                None
            }
            _ => None,
        };
    }
    found
}

fn literal<'s>(node: Node<'_>, source: &'s str) -> Option<&'s str> {
    matches!(node.kind(), "string" | "template_string")
        .then(|| text(node, source).trim_matches(['"', '\'', '`']))
}

/// The text that the object literal `object` has under `name`.
fn property<'s>(object: Node<'_>, name: &str, source: &'s str) -> Option<&'s str> {
    if object.kind() != "object" {
        return None;
    }
    children(object).into_iter().find_map(|pair| {
        let key = pair.child_by_field_name("key")?;
        let value = pair.child_by_field_name("value")?;
        if text(key, source).trim_matches(['"', '\'']) != name {
            return None;
        }
        literal(value, source)
    })
}

/// `./x` of `require('./x')`, `require('./x').y` and `await import('./x')`.
fn required<'s>(value: Node<'_>, source: &'s str) -> Option<&'s str> {
    let mut at = value;
    loop {
        at = match at.kind() {
            "call_expression" => {
                let function = at.child_by_field_name("function")?;
                if matches!(text(function, source), "require" | "import") {
                    let argument = at.child_by_field_name("arguments")?.named_child(0)?;
                    return literal(argument, source);
                }
                function
            }
            "member_expression" => at.child_by_field_name("object")?,
            "await_expression" | "parenthesized_expression" => at.named_child(0)?,
            _ => return None,
        };
    }
}

struct Param<'s> {
    name: &'s str,
    ty: &'s str,
    names: Vec<&'s str>,
}

fn params<'s>(function: Node<'_>, source: &'s str) -> Vec<Param<'s>> {
    let nodes = match function.child_by_field_name("parameter") {
        Some(only) => vec![only],
        None => function
            .child_by_field_name("parameters")
            .map(children)
            .unwrap_or_default(),
    };
    let mut found = Vec::new();
    for node in nodes {
        let pattern = node
            .child_by_field_name("pattern")
            .or_else(|| node.child_by_field_name("left"))
            .unwrap_or(node);
        // `this: void` only tells TypeScript something.
        if pattern.kind() == "this" {
            continue;
        }
        found.push(Param {
            name: text(pattern, source),
            ty: node
                .child_by_field_name("type")
                .map_or("", |ty| text(ty, source)),
            names: variables(pattern, source),
        });
    }
    found
}

fn is_request_name(name: &str) -> bool {
    matches!(plain(name).as_str(), "req" | "request")
}

fn is_request(param: &Param<'_>) -> bool {
    is_request_name(param.name) || param.ty.contains("Request")
}

fn is_response(param: &Param<'_>) -> bool {
    matches!(
        plain(param.name).as_str(),
        "res" | "resp" | "response" | "reply"
    ) || param.ty.contains("Response")
        || param.ty.contains("Reply")
}

fn is_context(param: &Param<'_>) -> bool {
    matches!(plain(param.name).as_str(), "c" | "ctx" | "context") || param.ty.contains("Context")
}

/// The parameters of a function that answers requests.
struct Shape<'s> {
    request: Vec<&'s str>,
    response: Option<&'s str>,
    next: Option<&'s str>,
}

/// `(req, res[, next])`, `(ctx[, next])` or `(request[, …])`. Four parameters handle errors.
fn shape<'s>(function: Node<'_>, source: &'s str) -> Option<Shape<'s>> {
    let mut params = params(function, source);
    if params.is_empty() || params.len() > 3 {
        return None;
    }
    let pair = params.len() > 1 && is_request(&params[0]) && is_response(&params[1]);
    let alone = params.len() < 3 && (is_request(&params[0]) || is_context(&params[0]));
    if !pair && !alone {
        return None;
    }
    let next = if pair {
        params.get(2).map(|param| param.name)
    } else {
        params
            .get(1)
            .map(|param| param.name)
            .filter(|name| plain(name) == "next")
    };
    Some(Shape {
        response: pair.then(|| params[1].name),
        next,
        request: std::mem::take(&mut params[0].names),
    })
}

/// The name a function is known by: what it is assigned to, or else its own.
fn function_name<'s>(function: Node<'_>, source: &'s str) -> &'s str {
    let mut at = function;
    while let Some(parent) = at.parent() {
        let target = match parent.kind() {
            "variable_declarator" | "public_field_definition" => parent.child_by_field_name("name"),
            "field_definition" => parent.child_by_field_name("property"),
            "pair" => parent.child_by_field_name("key"),
            "assignment_expression" => parent.child_by_field_name("left"),
            "arguments"
            | "call_expression"
            | "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression" => {
                at = parent;
                continue;
            }
            _ => None,
        };
        if let Some(name) = target.and_then(|t| segments(t, source).first().copied()) {
            return name;
        }
        break;
    }
    function
        .child_by_field_name("name")
        .map_or("", |name| text(name, source))
}

/// `module.exports = function …` or `export default function …`.
fn is_module_export(function: Node<'_>, source: &str) -> bool {
    let mut at = function.parent();
    while let Some(node) = at {
        match node.kind() {
            "arguments" | "call_expression" | "parenthesized_expression" => at = node.parent(),
            "assignment_expression" => {
                return node
                    .child_by_field_name("left")
                    .is_some_and(|left| text(left, source) == "module.exports");
            }
            "export_statement" => return text(node, source).starts_with("export default"),
            _ => return false,
        }
    }
    false
}

/// The function that `call` hands the request to.
fn passes_request<'s>(call: Node<'_>, source: &'s str) -> Option<&'s str> {
    let arguments = call.child_by_field_name("arguments")?;
    let passes = children(arguments).into_iter().any(|argument| {
        let name = text(argument, source);
        argument.kind() == "identifier" && (is_request_name(name) || name == "ctx")
            || argument.kind() == "object"
                && children(argument)
                    .into_iter()
                    .any(|part| is_request_name(text(part, source)))
    });
    if !passes {
        return None;
    }
    segments(call.child_by_field_name("function")?, source)
        .first()
        .copied()
}

fn calls_in(root: Node<'_>, into_functions: bool) -> Vec<Node<'_>> {
    let mut calls = walk(root, into_functions);
    calls.retain(|node| node.kind() == "call_expression");
    calls
}

/// The path of `router.route('/x')` in a chain such as `router.route('/x').get(…)`; empty when it is
/// not a literal.
fn chained_path<'s>(callee: Node<'_>, source: &'s str) -> Option<&'s str> {
    let mut at = callee.child_by_field_name("object")?;
    while at.kind() == "call_expression" {
        let function = at.child_by_field_name("function")?;
        if segments(function, source).first() == Some(&"route") {
            let path = at.child_by_field_name("arguments")?.named_child(0)?;
            return Some(literal(path, source).unwrap_or(""));
        }
        at = function.child_by_field_name("object")?;
    }
    None
}

fn read_route(call: Node<'_>, source: &str) -> Option<Route> {
    let callee = call.child_by_field_name("function")?;
    let args = children(call.child_by_field_name("arguments")?);
    let first = *args.first()?;
    let chain = segments(callee, source);
    let verb = *chain.first()?;
    // What an HTTP client does with an answer is not a route.
    if chain.contains(&"interceptors") {
        return None;
    }
    let literal_at = |at: usize| args.get(at).and_then(|arg| literal(*arg, source));
    let chained = chained_path(callee, source);
    let on_object = callee.kind() == "member_expression";
    let mut route = Route {
        line: call.start_position().row as u64 + 1,
        ..Route::default()
    };
    if on_object {
        // `router` in `router.post`, `args.router.post` and `router.route('/x').post`.
        let receiver = chain[1..]
            .iter()
            .find(|name| !METHODS.contains(name) && !matches!(**name, "route" | "use"));
        route.receiver = receiver.copied().unwrap_or("").to_owned();
    }
    if on_object && METHODS.contains(&verb) && (chained.is_some() || args.len() > 1) {
        if chained.is_none() && (is_function(first.kind()) || first.kind() == "object") {
            return None;
        }
        route.method = (verb != "all").then(|| verb.to_ascii_uppercase());
        // Koa routes may have a name before the path.
        route.path = chained
            .filter(|path| !path.is_empty())
            .or_else(|| literal_at(1).filter(|path| path.starts_with('/')))
            .or_else(|| literal_at(0))
            .map(str::to_owned);
    } else if on_object
        && (matches!(verb, "use" | "register" | "addHook") || verb == "route" && args.len() == 2)
    {
        let whole = text(call, source);
        // Such a Fastify limiter only does something on routes that ask for it.
        if whole.contains("global: false") || whole.contains("global:false") {
            return None;
        }
        route.mounts = true;
        if verb != "addHook" {
            route.path = literal_at(0)
                .or_else(|| args.iter().find_map(|arg| property(*arg, "prefix", source)))
                .map(str::to_owned);
        }
    } else if on_object && verb == "route" && first.kind() == "object" {
        route.path = property(first, "url", source)
            .or_else(|| property(first, "path", source))
            .map(str::to_owned);
        route.method = property(first, "method", source).map(str::to_ascii_uppercase);
    } else {
        // A helper of the project: `addRoute(router, 'post', '/login', …, handler)`.
        let at = (0..args.len().min(3))
            .find(|at| literal_at(*at).is_some_and(|path| path.starts_with('/')))?;
        if at + 1 >= args.len() {
            return None;
        }
        route.receiver.clear();
        route.path = literal_at(at).map(str::to_owned);
        route.method = (0..at)
            .filter_map(literal_at)
            .find(|word| METHODS.contains(&word.to_ascii_lowercase().as_str()))
            .map(str::to_ascii_uppercase);
        route.names.extend(names_in(callee, source, false));
        route.refs.extend(names_in(callee, source, false));
    }
    read_arguments(callee, &args, source, &mut route);
    Some(route)
}

/// Notes the names in the arguments of a route.
fn read_arguments(callee: Node<'_>, args: &[Node<'_>], source: &str, route: &mut Route) {
    for arg in args {
        // An error handler may answer 429 for something else.
        if is_function(arg.kind()) && params(*arg, source).len() == 4 {
            continue;
        }
        route.names.extend(names_in(*arg, source, true));
        route.refs.extend(names_in(*arg, source, false));
        for call in calls_in(*arg, true) {
            route
                .refs
                .extend(passes_request(call, source).map(str::to_owned));
            route.logs_in |= checks_login(call, source);
        }
        for call in calls_in(*arg, false) {
            route
                .modules
                .extend(required(call, source).map(str::to_owned));
        }
    }
    // `router.route('/x').all(limiter).get(handler)`
    for call in calls_in(callee, false) {
        let function = call.child_by_field_name("function");
        if function.is_some_and(|f| segments(f, source).first() == Some(&"all")) {
            route.names.extend(names_in(call, source, true));
        }
    }
}

/// `passport.authenticate('local')`. Strategies such as `jwt` only read a token that was given out
/// after a login.
fn checks_login(call: Node<'_>, source: &str) -> bool {
    let method = call
        .child_by_field_name("function")
        .and_then(|callee| segments(callee, source).first().copied());
    let strategy = call
        .child_by_field_name("arguments")
        .and_then(|arguments| children(arguments).first().copied())
        .and_then(|first| literal(first, source))
        .map(plain);
    let reads_token = ["jwt", "bearer", "token", "session", "apikey", "anonym"];
    method == Some("authenticate")
        && strategy.is_some_and(|name| !name.is_empty() && !contains_any(&name, &reads_token))
}

/// The path that Next.js serves the file under.
fn next_path(rel: &str) -> Option<String> {
    let stem = SCRIPTS.iter().find_map(|ext| rel.strip_suffix(*ext))?;
    let rooted = format!("/{stem}");
    if let Some((_, path)) = rooted.split_once("/pages/api/") {
        return Some(format!(
            "/api/{}",
            path.strip_suffix("/index").unwrap_or(path)
        ));
    }
    let (_, path) = rooted.strip_suffix("/route")?.split_once("/app/")?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.starts_with('(')).collect();
    Some(format!("/{}", parts.join("/")))
}

/// The routes that a Next.js file exports, with the node that holds each handler.
fn next_routes<'t>(root: Node<'t>, path: &str, source: &str) -> Vec<(Node<'t>, Route)> {
    let mut found = Vec::new();
    let passed: Vec<String> = calls_in(root, true)
        .into_iter()
        .filter_map(|call| passes_request(call, source))
        .map(str::to_owned)
        .collect();
    for statement in children(root) {
        if statement.kind() != "export_statement" {
            continue;
        }
        let mut holders = Vec::new();
        if text(statement, source).starts_with("export default") {
            let method = source.contains("POST").then(|| "POST".to_owned());
            holders.push((statement, method));
        } else if let Some(declaration) = statement.child_by_field_name("declaration") {
            let mut named = children(declaration);
            named.retain(|node| node.kind() == "variable_declarator");
            named.push(declaration);
            for node in named {
                let name = node
                    .child_by_field_name("name")
                    .map_or("", |name| text(name, source));
                if METHODS.contains(&name.to_ascii_lowercase().as_str()) {
                    holders.push((node, Some(name.to_owned())));
                }
            }
        }
        for (holder, method) in holders {
            let mut route = Route {
                path: Some(path.to_owned()),
                method,
                names: names_in(holder, source, true),
                refs: names_in(holder, source, false),
                ..Route::default()
            };
            route.refs.extend(passed.iter().cloned());
            found.push((holder, route));
        }
    }
    found
}

/// Whether `node` is inside a function that answers requests.
fn is_per_request(node: Node<'_>, source: &str) -> bool {
    let mut at = node.parent();
    while let Some(node) = at {
        if is_function(node.kind()) && shape(node, source).is_some() {
            return true;
        }
        at = node.parent();
    }
    false
}

/// Whether a limiter called `name` is recognised by its name alone.
fn is_telling(name: &str) -> bool {
    name.len() > 2 && name != "middleware" && !COMMON.contains(&name)
}

fn read_binding(node: Node<'_>, source: &str, facts: &mut FileFacts) {
    let fields = match node.kind() {
        "variable_declarator" => ("name", "value"),
        "assignment_expression" => ("left", "right"),
        _ => ("key", "value"),
    };
    let (Some(target), Some(value)) = (
        node.child_by_field_name(fields.0),
        node.child_by_field_name(fields.1),
    ) else {
        return;
    };
    if let Some(spec) = required(value, source) {
        for name in variables(target, source) {
            if speaks_of_limit(spec) && is_telling(name) {
                facts.limiters.insert(name.to_owned());
            }
            facts.imports.insert(name.to_owned(), spec.to_owned());
        }
    }
    let Some(name) = segments(target, source).first().copied() else {
        return;
    };
    if value.kind() == "call_expression" || value.kind() == "new_expression" {
        let maker = segments(value, source).first().copied().unwrap_or("");
        if maker.ends_with("Router") {
            facts.routers.insert(name.to_owned());
        }
    }
    let passes_on = matches!(
        value.kind(),
        "array" | "identifier" | "member_expression" | "call_expression" | "new_expression"
    );
    if passes_on && is_telling(name) && !is_per_request(node, source) {
        let names = names_in(value, source, false);
        if names.contains(LIMITED) {
            facts.limiters.insert(name.to_owned());
        } else {
            facts.aliases.push((name.to_owned(), names));
        }
    }
}

fn read_import(import: Node<'_>, source: &str, facts: &mut FileFacts) {
    let Some(spec) = import
        .child_by_field_name("source")
        .and_then(|spec| literal(spec, source))
    else {
        return;
    };
    for node in walk(import, true) {
        // `a` of `{ a as b }` is not a name in this file.
        let renamed = node.parent().is_some_and(|parent| {
            parent
                .child_by_field_name("alias")
                .is_some_and(|alias| alias.id() != node.id())
        });
        if node.kind() != "identifier" || renamed {
            continue;
        }
        let name = text(node, source);
        if speaks_of_limit(spec) && is_telling(name) {
            facts.limiters.insert(name.to_owned());
        }
        facts.imports.insert(name.to_owned(), spec.to_owned());
    }
}

/// A function that looks after the rate itself, such as middleware that answers 429.
fn is_limiter(function: Node<'_>, name: &str, source: &str) -> bool {
    // One that only sets up routes has limiters in it too.
    let sets_up = [
        "Router(", ".post(", ".use(", ".get('/", ".get(\"/", ".listen(",
    ];
    is_telling(name)
        && !METHODS.contains(&name.to_ascii_lowercase().as_str())
        && !plain(name).contains("error")
        && !contains_any(text(function, source), &sets_up)
        && names_in(function, source, true).contains(LIMITED)
}

fn read_facts(rel: &str, source: &str) -> Option<FileFacts> {
    let tree = parse_poly(PolyLang::from_path(rel)?, source)?;
    let root = tree.root_node();
    let mut facts = FileFacts {
        rel: rel.to_owned(),
        express_app: express_app(source),
        knows_express_header: knows_express_header(source),
        ..FileFacts::default()
    };
    let limits = names_in(root, source, true).contains(LIMITED);
    let folder = rel.rsplit_once('/').map_or("", |(folder, _)| folder);
    let key = module_key(rel);
    facts.limits_all = limits
        && matches!(key.rsplit('/').next(), Some("middleware" | "proxy"))
        && (folder.is_empty() || folder.ends_with("src"))
        && source.contains("next/server");
    // Node of a route -> its place in the list.
    let mut places: HashMap<usize, usize> = HashMap::new();
    if let Some(path) = next_path(rel) {
        for (holder, route) in next_routes(root, &path, source) {
            places.insert(holder.id(), facts.routes.len());
            facts.routes.push(route);
        }
    }
    for node in walk(root, true) {
        match node.kind() {
            "import_statement" => read_import(node, source, &mut facts),
            "variable_declarator" | "assignment_expression" | "pair" => {
                read_binding(node, source, &mut facts);
            }
            "call_expression" => {
                if let Some(route) = read_route(node, source) {
                    places.insert(node.id(), facts.routes.len());
                    facts.routes.push(route);
                }
            }
            kind if is_function(kind) => {
                let name = function_name(node, source);
                if limits && is_limiter(node, name, source) {
                    facts.limiters.insert(name.to_owned());
                }
                let Some(shape) = shape(node, source) else {
                    continue;
                };
                facts.handler_names.push(name.to_owned());
                if let Some(mut handler) = read_handler(node, &shape, source) {
                    handler.name = name.to_owned();
                    handler.is_module = is_module_export(node, source);
                    handler.route = written_in(node, &places);
                    facts.handlers.push(handler);
                }
            }
            _ => {}
        }
    }
    Some(facts)
}

/// The first line with `= express()`, when the file does not add helmet itself.
fn express_app(source: &str) -> Option<u64> {
    if !source.contains("= express()") || source.contains("helmet") {
        return None;
    }
    let line = source.lines().position(|line| {
        !line.trim_start().starts_with(['/', '*']) && line.contains("= express()")
    })?;
    Some(line as u64 + 1)
}

fn knows_express_header(source: &str) -> bool {
    contains_any(
        source,
        &[
            "x-powered-by",
            "X-Powered-By",
            "hidePoweredBy",
            "X-POWERED-BY",
        ],
    )
}

/// The route whose call `function` is an argument of.
fn written_in(function: Node<'_>, places: &HashMap<usize, usize>) -> Option<usize> {
    let mut at = Some(function);
    while let Some(node) = at {
        if let Some(place) = places.get(&node.id()) {
            return Some(*place);
        }
        at = node.parent().filter(|parent| !is_function(parent.kind()));
    }
    None
}

/// What a handler works with while its body is read.
struct Scope<'s> {
    source: &'s str,
    /// The request and the variables made from it.
    input: HashSet<&'s str>,
    request: &'s [&'s str],
    response: Option<&'s str>,
}

impl Scope<'_> {
    fn is_input(&self, node: Node<'_>) -> bool {
        variables(node, self.source)
            .iter()
            .any(|name| self.input.contains(name))
    }

    /// `req.file`, `req.files` or `ctx.request.files`.
    fn is_upload(&self, node: Node<'_>) -> bool {
        let chain = segments(node, self.source);
        let (Some(last), Some(root)) = (chain.first(), chain.last()) else {
            return false;
        };
        matches!(*last, "file" | "files")
            && self.request.contains(root)
            && (chain.len() == 2 || chain.len() == 3 && chain[1] == "request")
    }
}

/// Reads what a handler does. `None` when there is nothing to limit.
fn read_handler(function: Node<'_>, shape: &Shape<'_>, source: &str) -> Option<Handler> {
    let body = function.child_by_field_name("body")?;
    let nodes = walk(body, true);
    if is_middleware(body, &nodes, shape, source) || is_admin_only(&nodes, source) {
        return None;
    }
    let mut scope = Scope {
        source,
        input: shape.request.iter().copied().collect(),
        request: &shape.request,
        response: shape.response,
    };
    let mut work: Option<Work> = None;
    let mut credentials = Credentials::Untouched;
    for node in &nodes {
        let done = match node.kind() {
            "variable_declarator" | "assignment_expression" => {
                let (to, from) = if node.kind() == "variable_declarator" {
                    ("name", "value")
                } else {
                    ("left", "right")
                };
                if let (Some(to), Some(from)) =
                    (node.child_by_field_name(to), node.child_by_field_name(from))
                {
                    if to.kind() != "member_expression" && scope.is_input(from) {
                        scope.input.extend(variables(to, source));
                    }
                }
                None
            }
            "member_expression" => scope.is_upload(*node).then_some(Work::Upload),
            "call_expression" | "new_expression" => {
                let done = call_work(*node, body, &scope);
                credentials = credentials.max(credential_call(*node, done, source));
                done
            }
            _ => None,
        };
        work = match (work, done) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    if work.is_none() && credentials == Credentials::Untouched {
        return None;
    }
    Some(Handler {
        line: function.start_position().row as u64 + 1,
        name: String::new(),
        is_module: false,
        route: None,
        work,
        credentials,
        names: names_in(function, source, true),
    })
}

/// True for a function that only lets the request through or turns it away.
fn is_middleware(body: Node<'_>, nodes: &[Node<'_>], shape: &Shape<'_>, source: &str) -> bool {
    let Some(next) = shape.next else {
        return false;
    };
    let is_next = |node: &Node<'_>| {
        node.kind() == "call_expression"
            && node
                .child_by_field_name("function")
                .is_some_and(|f| text(f, source) == next)
            && node
                .child_by_field_name("arguments")
                .is_some_and(|arguments| children(arguments).is_empty())
    };
    if !nodes.iter().any(is_next) {
        return false;
    }
    let Some(response) = shape.response else {
        return true;
    };
    let last = children(body).last().map_or("", |node| text(*node, source));
    let ends_with_next = ["next(", "return next(", "await next("]
        .iter()
        .any(|start| last.starts_with(start));
    // Answers other than a refusal.
    let answers = nodes.iter().any(|node| {
        let Some(callee) = node
            .child_by_field_name("function")
            .filter(|_| node.kind() == "call_expression")
        else {
            return false;
        };
        let chain = segments(callee, source);
        let refuses = contains_any(text(callee, source), &["status(4", "status(5"]);
        chain.len() > 1
            && !refuses
            && (chain.last() == Some(&response)
                && matches!(
                    chain[0],
                    "json" | "send" | "render" | "end" | "sendFile" | "download" | "redirect"
                )
                || chain[0] == "pipe" && text(*node, source).contains(response))
    });
    ends_with_next || !answers
}

/// `if (!user.isAdmin) …` or `requireAdmin(req)`.
fn is_admin_only(nodes: &[Node<'_>], source: &str) -> bool {
    nodes.iter().any(|node| match node.kind() {
        "unary_expression" => {
            let check = text(*node, source);
            check.starts_with('!') && check.len() < 100 && plain(check).contains("admin")
        }
        "call_expression" => node
            .child_by_field_name("function")
            .is_some_and(|f| segments(f, source).first().is_some_and(|f| guards_admin(f))),
        _ => false,
    })
}

/// `requireAdmin`, `isAdmin`, `adminOnly`.
fn guards_admin(name: &str) -> bool {
    let name = plain(name);
    let checks = [
        "require", "ensure", "assert", "check", "verify", "must", "guard", "only", "auth", "is",
        "has",
    ];
    name.contains("admin")
        && (name.ends_with("only") || checks.iter().any(|check| name.starts_with(check)))
}

fn credential_call(call: Node<'_>, work: Option<Work>, source: &str) -> Credentials {
    let name = call
        .child_by_field_name("function")
        .and_then(|f| segments(f, source).first().map(|name| plain(name)))
        .unwrap_or_default();
    let compares = work == Some(Work::Hash) && contains_any(&name, &["compare", "verify"]);
    let checks = [
        "authenticate",
        "comparepassword",
        "checkpassword",
        "verifypassword",
        "validatepassword",
        "signinwithpassword",
    ];
    let handles = [
        "login",
        "signin",
        "signup",
        "register",
        "password",
        "reset",
        "verify",
        "compare",
        "validate",
        "credential",
        "create",
        "otp",
    ];
    if compares || contains_any(&name, &checks) {
        Credentials::Checked
    } else if contains_any(&name, &handles) {
        Credentials::Handled
    } else {
        Credentials::Untouched
    }
}

/// The expensive thing that `call` does, if any.
fn call_work(call: Node<'_>, body: Node<'_>, scope: &Scope<'_>) -> Option<Work> {
    let source = scope.source;
    let chain = segments(call, source);
    let method = *chain.first()?;
    let root = *chain.last()?;
    let owner = chain.get(1).map(|name| plain(name)).unwrap_or_default();
    // Not `/x/.exec(…)`.
    let bare = call
        .child_by_field_name("function")
        .or_else(|| call.child_by_field_name("constructor"))
        .is_some_and(|callee| callee.kind() == "identifier");
    let args = call
        .child_by_field_name("arguments")
        .map(children)
        .unwrap_or_default();
    let on_input = args.first().is_some_and(|path| scope.is_input(*path));

    let starts = [
        "exec",
        "execSync",
        "execFile",
        "execFileSync",
        "execAsync",
        "execFileAsync",
        "execPromise",
        "spawn",
        "spawnSync",
        "fork",
    ];
    if starts.contains(&method)
        && (matches!(owner.as_str(), "childprocess" | "cp")
            || bare && source.contains("child_process"))
        || bare && matches!(method, "execa" | "execaCommand")
    {
        return Some(Work::Process);
    }
    let hashes = matches!(
        method,
        "hash" | "hashSync" | "compare" | "compareSync" | "verify" | "verifySync"
    );
    if matches!(method, "scrypt" | "scryptSync" | "pbkdf2" | "pbkdf2Sync")
        || hashes
            && (contains_any(&owner, &["bcrypt", "argon2"])
                || bare
                    && !method.starts_with("verify")
                    && contains_any(source, &["bcrypt", "argon2"]))
    {
        return Some(Work::Hash);
    }
    if matches!(
        root,
        "sharp"
            | "Jimp"
            | "archiver"
            | "AdmZip"
            | "JSZip"
            | "unzipper"
            | "createCanvas"
            | "puppeteer"
            | "ffmpeg"
            | "PDFDocument"
    ) {
        return Some(Work::Media);
    }
    if matches!(root, "formidable" | "busboy" | "Busboy" | "multiparty") {
        return Some(Work::Upload);
    }
    let on_files = matches!(
        owner.as_str(),
        "fs" | "fsp" | "fspromises" | "fse" | "fsextra" | "promises"
    ) || bare && contains_any(source, &["'fs", "\"fs", "node:fs"]);
    // Reading a file that is always the same costs next to nothing.
    let reads = matches!(
        method,
        "readFile" | "readFileSync" | "createReadStream" | "readJson"
    ) && on_input;
    let writes = matches!(
        method,
        "readdir"
            | "readdirSync"
            | "writeFile"
            | "writeFileSync"
            | "appendFile"
            | "appendFileSync"
            | "createWriteStream"
            | "copyFile"
            | "copyFileSync"
            | "outputFile"
    );
    let sends = matches!(method, "sendFile" | "sendfile" | "download")
        && on_input
        && scope.response.is_some_and(|name| chain.contains(&name));
    if on_files && (reads || writes) || sends {
        return Some(Work::Files);
    }
    (is_database(&chain, source) && is_waited_for(call, body, method, &args))
        .then_some(Work::Database)
}

fn is_database(chain: &[&str], source: &str) -> bool {
    let method = chain[0];
    let owners = &chain[usize::from(chain.len() > 1)..];
    let named = owners.iter().any(|owner| {
        let owner = plain(owner);
        matches!(
            owner.as_str(),
            "db" | "database"
                | "prisma"
                | "knex"
                | "mongoose"
                | "redis"
                | "redisclient"
                | "sequelize"
                | "drizzle"
                | "dbclient"
                | "pgclient"
                | "entitymanager"
                | "datasource"
        ) || matches!(owner.as_str(), "pool" | "connection" | "conn" | "client")
            && matches!(method, "query" | "execute")
    });
    if named {
        return true;
    }
    let queries = [
        "find",
        "findOne",
        "findOneBy",
        "findById",
        "findByPk",
        "findAll",
        "findMany",
        "findFirst",
        "findUnique",
        "findOrCreate",
        "findAndCountAll",
        "findOneAndUpdate",
        "findOneAndDelete",
        "findByIdAndUpdate",
        "findByIdAndDelete",
        "create",
        "bulkCreate",
        "insertMany",
        "update",
        "updateOne",
        "updateMany",
        "deleteOne",
        "deleteMany",
        "destroy",
        "aggregate",
        "count",
        "countDocuments",
        "paginate",
    ];
    let Some(owner) = chain.get(1).filter(|_| queries.contains(&method)) else {
        return false;
    };
    let lower = plain(owner);
    let is_class = owner.starts_with(|c: char| c.is_ascii_uppercase())
        && !matches!(*owner, "Object" | "Array" | "Promise" | "Map" | "Set");
    contains_any(&lower, &["model", "repository"])
        || is_class && contains_any(source, &["odel", "mongoose", "sequelize", "typeorm"])
}

/// `await db.find(…)` or `db.query(…, callback)`.
fn is_waited_for(call: Node<'_>, body: Node<'_>, method: &str, args: &[Node<'_>]) -> bool {
    let calls_back = args.len() > 1 && args.last().is_some_and(|arg| is_function(arg.kind()));
    if calls_back && !matches!(method, "on" | "once") {
        return true;
    }
    let mut at = Some(call);
    while let Some(node) = at {
        if node.kind() == "await_expression" {
            return true;
        }
        at = node.parent().filter(|_| node.id() != body.id());
    }
    false
}

/// `src/routes/users` for `src/routes/users.js` and `src/routes/users/index.ts`.
fn module_key(path: &str) -> &str {
    let path = SCRIPTS
        .iter()
        .find_map(|ext| path.strip_suffix(*ext))
        .unwrap_or(path);
    path.strip_suffix("/index").unwrap_or(path)
}

/// The file that `spec` means in the file `rel`.
fn resolve(rel: &str, spec: &str, modules: &HashMap<String, usize>) -> Option<usize> {
    if !spec.starts_with('.') {
        return None;
    }
    let mut parts: Vec<&str> = rel.split('/').collect();
    parts.pop();
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    modules.get(module_key(&parts.join("/"))).copied()
}

/// The part of a path before its first parameter or pattern, without a slash at the end.
fn fixed_part(path: &str) -> &str {
    path.split([':', '*', '{', '(', '?', '[', '$', '+'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
}

fn is_under(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A router's place in the app.
#[derive(Debug, Default, Clone)]
struct Base {
    path: String,
    limited: bool,
    admin: bool,
}

struct Project {
    files: Vec<FileFacts>,
    /// Names of functions and variables that limit the rate, besides those that say so.
    limiters: HashSet<String>,
    /// For each file, the `(file, route)` pairs that name something from it.
    used_in: Vec<Vec<(usize, usize)>>,
    /// `(file, variable)` of routers with a limiter for all their routes.
    limited_routers: HashSet<(usize, String)>,
    admin_routers: HashSet<(usize, String)>,
    /// Paths with a limiter for everything under them.
    limited_paths: Vec<String>,
}

impl Project {
    /// `None` when the whole app is behind a limiter.
    fn new(files: Vec<FileFacts>) -> Option<Self> {
        if files.iter().any(|file| {
            file.limits_all
                || file
                    .imports
                    .values()
                    .any(|spec| spec == "@nestjs/throttler")
        }) {
            return None;
        }
        let modules: HashMap<String, usize> = files
            .iter()
            .enumerate()
            .map(|(at, file)| (module_key(&file.rel).to_owned(), at))
            .collect();
        let mut used_in = vec![Vec::new(); files.len()];
        for (at, file) in files.iter().enumerate() {
            for (place, route) in file.routes.iter().enumerate() {
                let named = route.refs.iter().filter_map(|name| file.imports.get(name));
                let targets: HashSet<usize> = named
                    .chain(&route.modules)
                    .filter_map(|spec| resolve(&file.rel, spec, &modules))
                    .collect();
                for target in targets {
                    used_in[target].push((at, place));
                }
            }
        }
        let mut project = Self {
            limiters: all_limiters(&files),
            files,
            used_in,
            limited_routers: HashSet::new(),
            admin_routers: HashSet::new(),
            limited_paths: Vec::new(),
        };
        project.read_mounts().then_some(project)
    }

    /// Notes the limiters and admin checks put in front of routers. False when the app has one.
    fn read_mounts(&mut self) -> bool {
        let mut limited_routers = HashSet::new();
        let mut admin_routers = HashSet::new();
        let mut limited_paths = Vec::new();
        for (at, file) in self.files.iter().enumerate() {
            for route in file.routes.iter().filter(|route| route.mounts) {
                let folder = fixed_part(route.path.as_deref().unwrap_or(""));
                if !self.is_limited(&route.names) {
                    if folder.is_empty() && route.refs.iter().any(|name| guards_admin(name)) {
                        admin_routers.insert((at, route.receiver.clone()));
                    }
                } else if !folder.is_empty() {
                    limited_paths.push(folder.to_owned());
                } else if is_app(file, &route.receiver) {
                    return false;
                } else {
                    limited_routers.insert((at, route.receiver.clone()));
                }
            }
        }
        self.limited_routers = limited_routers;
        self.admin_routers = admin_routers;
        self.limited_paths = limited_paths;
        true
    }

    fn is_limited(&self, names: &HashSet<String>) -> bool {
        names.iter().any(|name| self.limiters.contains(name))
    }

    /// Where the router `receiver` of a file is mounted; empty when that is not known.
    fn bases(&self, file: usize, receiver: &str, depth: u8) -> Vec<Base> {
        let own = self.files[file]
            .routes
            .iter()
            .enumerate()
            .filter(|(_, route)| route.receiver != receiver && route.refs.contains(receiver))
            .map(|(place, _)| (file, place));
        let mut found = Vec::new();
        for (at, place) in own.chain(self.used_in[file].iter().copied()).take(8) {
            let mount = &self.files[at].routes[place];
            if !mount.mounts || at == file && mount.receiver == receiver {
                continue;
            }
            let path = mount.path.as_deref().unwrap_or("");
            let key = (at, mount.receiver.clone());
            let here = Base {
                path: path.trim_end_matches('/').to_owned(),
                limited: self.is_limited(&mount.names) || self.limited_routers.contains(&key),
                admin: mentions_admin(mount) || self.admin_routers.contains(&key),
            };
            let outer = if depth == 0 || is_app(&self.files[at], &mount.receiver) {
                Vec::new()
            } else {
                self.bases(at, &mount.receiver, depth - 1)
            };
            if outer.is_empty() {
                found.push(here);
                continue;
            }
            for base in outer {
                found.push(Base {
                    path: format!("{}{}", base.path, here.path),
                    limited: base.limited || here.limited,
                    admin: base.admin || here.admin,
                });
            }
        }
        found
    }

    /// Whether the route is, or may be, behind a limiter.
    fn is_behind_limiter(&self, file: usize, route: &Route, bases: &[Base]) -> bool {
        let on_router = self.limited_routers.iter().any(|(at, router)| {
            *at == file && (*router == route.receiver || route.refs.contains(router))
        });
        if on_router || self.is_limited(&route.names) || bases.iter().any(|base| base.limited) {
            return true;
        }
        let unknown = bases.is_empty()
            && !route.receiver.is_empty()
            && !is_app(&self.files[file], &route.receiver);
        if unknown && !(self.limited_paths.is_empty() && self.limited_routers.is_empty()) {
            return true;
        }
        let Some(path) = route.path.as_deref() else {
            return !self.limited_paths.is_empty();
        };
        let own = [Base::default()];
        let bases: &[Base] = if bases.is_empty() { &own[..] } else { bases };
        bases.iter().any(|base| {
            let full = format!("{}{path}", base.path);
            self.limited_paths
                .iter()
                .any(|folder| is_under(&full, folder))
        })
    }

    /// The routes that `handler` answers.
    fn routes_of(
        &self,
        file: usize,
        handler: &Handler,
        by_name: &HashMap<&str, Vec<(usize, usize)>>,
        defined: &HashMap<&str, usize>,
    ) -> Vec<(usize, usize)> {
        let answers = |(at, place): &(usize, usize)| {
            let route = &self.files[*at].routes[*place];
            !route.mounts || route.path.is_some()
        };
        if let Some(place) = handler.route {
            let own = Some((file, place));
            return own.into_iter().filter(answers).collect();
        }
        let users = &self.used_in[file];
        if handler.is_module {
            return users.iter().copied().filter(answers).collect();
        }
        let named: Vec<(usize, usize)> = by_name
            .get(handler.name.as_str())
            .into_iter()
            .flatten()
            .copied()
            .filter(answers)
            .collect();
        let direct: Vec<(usize, usize)> = named
            .iter()
            .copied()
            .filter(|route| route.0 == file || users.contains(route))
            .collect();
        if !direct.is_empty() {
            return direct;
        }
        // Through an index file or an object, the name has to be enough.
        let alone = defined.get(handler.name.as_str()) == Some(&1) && handler.name.len() > 4;
        let key = module_key(&self.files[file].rel);
        let stem = plain(key.rsplit('/').next().unwrap_or(""));
        named
            .into_iter()
            .filter(|(at, place)| {
                let refs = &self.files[*at].routes[*place].refs;
                alone || refs.iter().any(|name| plain(name) == stem)
            })
            .collect()
    }

    /// Handlers to report, the most useful first.
    fn unlimited(&self) -> Vec<(Work, String, u64)> {
        let mut by_name: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
        let mut defined: HashMap<&str, usize> = HashMap::new();
        for (at, file) in self.files.iter().enumerate() {
            for (place, route) in file.routes.iter().enumerate() {
                for name in &route.refs {
                    by_name.entry(name).or_default().push((at, place));
                }
            }
            for name in &file.handler_names {
                *defined.entry(name).or_default() += 1;
            }
        }
        let mut found = Vec::new();
        for (at, file) in self.files.iter().enumerate() {
            for handler in &file.handlers {
                if self.is_limited(&handler.names) {
                    continue;
                }
                let routes = self.routes_of(at, handler, &by_name, &defined);
                if let Some(work) = self.judge(file, handler, &routes) {
                    found.push((work, file.rel.clone(), handler.line));
                }
            }
        }
        for (at, file) in self.files.iter().enumerate() {
            for place in self.other_logins(at) {
                // Its handler may be in the list already.
                let known = file.handlers.iter().any(|handler| {
                    handler.route == Some(place)
                        && found
                            .iter()
                            .any(|(_, rel, line)| *rel == file.rel && *line == handler.line)
                });
                if !known {
                    let line = file.routes[place].line;
                    found.push((Work::OtherLogin, file.rel.clone(), line));
                }
            }
        }
        found.sort();
        found.dedup();
        found.truncate(MAX_ALERTS);
        found
    }

    /// The login routes of a file without a limiter, when another one there has its own. That one
    /// would not need it if the whole router had one.
    fn other_logins(&self, file: usize) -> Vec<usize> {
        let routes = &self.files[file].routes;
        let is_open = |route: &Route| !self.is_limited(&route.names);
        let has_limited = routes.iter().any(|route| {
            let path = route.path.as_deref().unwrap_or("");
            !route.mounts && !is_open(route) && (route.logs_in || is_about_credentials(path, ""))
        });
        if !has_limited {
            return Vec::new();
        }
        let is_exposed = |route: &Route| {
            let router = (file, route.receiver.clone());
            let bases = self.bases(file, &route.receiver, 3);
            let path = route.path.as_deref().unwrap_or("");
            let is_covered = |start: &str| {
                let full = format!("{start}{path}");
                self.limited_paths
                    .iter()
                    .any(|folder| is_under(&full, folder))
            };
            !self.limited_routers.contains(&router)
                && !is_covered("")
                && !bases
                    .iter()
                    .any(|base| base.limited || is_covered(&base.path))
        };
        let mut found = Vec::new();
        for (place, route) in routes.iter().enumerate() {
            let posts = !route.mounts && route.method.as_deref() == Some("POST");
            if posts && route.logs_in && is_open(route) && is_exposed(route) {
                found.push(place);
            }
        }
        found
    }

    /// What to report about a handler of `file` with these routes.
    fn judge(
        &self,
        file: &FileFacts,
        handler: &Handler,
        routes: &[(usize, usize)],
    ) -> Option<Work> {
        let mut login = false;
        let mut admin = file
            .rel
            .split('/')
            .chain([handler.name.as_str()])
            .any(|part| plain(part).contains("admin"));
        // The page to log in as an admin is open to everyone.
        let mut open_door = false;
        for &(at, place) in routes {
            let route = &self.files[at].routes[place];
            let bases = self.bases(at, &route.receiver, 3);
            if self.is_behind_limiter(at, route, &bases) {
                return None;
            }
            let path = route.path.as_deref().unwrap_or("");
            admin |= mentions_admin(route)
                || bases.iter().any(|base| base.admin)
                || self.admin_routers.contains(&(at, route.receiver.clone()));
            open_door |= contains_any(&plain(path), &["login", "signin"])
                && !route.refs.iter().any(|name| guards_admin(name));
            let writes = matches!(route.method.as_deref(), Some("POST" | "PUT" | "PATCH"));
            let touches = handler.credentials != Credentials::Untouched
                || matches!(handler.work, Some(Work::Hash | Work::Database));
            let checks = handler.credentials == Credentials::Checked || writes && touches;
            let path = bases
                .first()
                .map_or("", |base| base.path.as_str())
                .to_owned()
                + path;
            if only_ends_something(&path, &handler.name) {
                return None;
            }
            login |= checks && is_about_credentials(&path, &handler.name);
        }
        if routes.is_empty() || admin && !(login && open_door) {
            return None;
        }
        if login {
            return Some(Work::Login);
        }
        handler.work
    }
}

/// All names that limit the rate, also through other variables.
fn all_limiters(files: &[FileFacts]) -> HashSet<String> {
    let mut limiters: HashSet<String> = files
        .iter()
        .flat_map(|file| file.limiters.iter().cloned())
        .collect();
    limiters.insert(LIMITED.to_owned());
    for _ in 0..4 {
        let more: Vec<String> = files
            .iter()
            .flat_map(|file| &file.aliases)
            .filter(|(name, value)| !limiters.contains(name) && !value.is_disjoint(&limiters))
            .map(|(name, _)| name.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        limiters.extend(more);
    }
    limiters
}

/// Whether `receiver` is the app itself rather than one of its routers.
fn is_app(file: &FileFacts, receiver: &str) -> bool {
    let name = plain(receiver);
    !file.routers.contains(receiver)
        && (name.ends_with("app")
            || name.ends_with("server")
            || matches!(
                name.as_str(),
                "express" | "fastify" | "koa" | "hono" | "instance" | "application" | "polka"
            ))
}

fn mentions_admin(route: &Route) -> bool {
    let path = route.path.as_deref().unwrap_or("");
    [path, route.receiver.as_str()]
        .into_iter()
        .chain(route.refs.iter().map(String::as_str))
        .any(|name| plain(name).contains("admin"))
}

/// Whether the route is about logging in, signing up, a password or a code sent to the user.
fn is_about_credentials(path: &str, name: &str) -> bool {
    path.split('/').chain([name]).any(|part| {
        let part = plain(part);
        let words = [
            "login",
            "signin",
            "signup",
            "password",
            "passwd",
            "twofactor",
            "verifycode",
            "authenticate",
        ];
        contains_any(&part, &words) && !part.ends_with("passwords") && !part.contains("logins")
            || matches!(
                part.as_str(),
                "register" | "registration" | "otp" | "totp" | "2fa" | "mfa"
            )
    })
}

/// `/logout`, `/2fa/setup/cancel`, `/2fa/status`: nothing to guess and little to do.
fn only_ends_something(path: &str, name: &str) -> bool {
    let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    [last, name].iter().any(|part| {
        matches!(
            plain(part).as_str(),
            "logout" | "signout" | "logoff" | "cancel" | "status"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::super::{verify_sast_findings_with_options, VerifyOptions};

    /// Alerts as "path:line".
    fn alerts_in(files: &[(&str, &str)], selected: Option<&[String]>) -> Vec<String> {
        alerts_of("missing-rate-limit", files, selected)
    }

    fn alerts_of(rule: &str, files: &[(&str, &str)], selected: Option<&[String]>) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        for (name, source) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, source).unwrap();
        }
        let mut findings = Vec::new();
        let opts = VerifyOptions {
            augment: true,
            selected_files: selected,
            ..VerifyOptions::default()
        };
        verify_sast_findings_with_options(dir.path(), &mut findings, &opts);
        let mut found: Vec<String> = findings
            .iter()
            .filter(|f| f.rule.strip_prefix("otto.verifier.js.") == Some(rule))
            .map(|f| format!("{}:{}", f.path, f.line.unwrap()))
            .collect();
        found.sort();
        found
    }

    fn alerts(files: &[(&str, &str)]) -> Vec<String> {
        alerts_in(files, None)
    }

    /// One Express file with these lines from line 4 on.
    fn express(lines: &str) -> Vec<String> {
        let source = format!(
            "const express = require('express');\nconst fs = require('fs');\nconst app = express();\n{lines}\n"
        );
        alerts(&[("app.js", source.as_str())])
    }

    const LOGIN: &str = "app.post('/login', async (req, res) => {\n  const ok = await users.checkPassword(req.body.name, req.body.password);\n  res.json({ ok });\n});";

    #[test]
    fn login_needs_a_limiter() {
        assert_eq!(express(LOGIN), ["app.js:4"]);
        let limited = LOGIN.replace("'/login',", "'/login', loginLimiter,");
        assert!(express(&limited).is_empty());
        // Showing the form checks nothing.
        assert!(express("app.get('/login', (req, res) => res.render('login'));").is_empty());
        // A delimiter is not a limiter.
        let delimiter = LOGIN.replace("'/login',", "'/login', delimiter,");
        assert_eq!(express(&delimiter), ["app.js:4"]);
    }

    #[test]
    fn an_express_app_names_itself_until_told_not_to() {
        let named = |files: &[(&str, &str)]| alerts_of("express-names-itself", files, None);
        let app = "import express from 'express';\n// const app = express();\nconst app = express();\nexport const other = express();\napp.listen(80);\n";
        assert_eq!(named(&[("src/app.ts", app)]), ["src/app.ts:3"]);
        // Tools and tests answer nobody.
        assert!(named(&[("scripts/app.ts", app)]).is_empty());
        let off = format!("{app}app.disable('x-powered-by');\n");
        assert!(named(&[("src/app.ts", off.as_str())]).is_empty());
        let helmet = format!("import helmet from 'helmet';\n{app}app.use(helmet());\n");
        assert!(named(&[("src/app.ts", helmet.as_str())]).is_empty());
        // Another file takes the header away.
        let headers = "export default (req, res, next) => {\n  res.removeHeader('X-Powered-By');\n  next();\n};\n";
        assert!(named(&[("src/app.ts", app), ("src/headers.ts", headers)]).is_empty());
    }

    #[test]
    fn a_login_route_needs_the_limiter_that_the_others_have() {
        let file = |setup: &str, first: &str, strategy: &str| {
            let source = format!(
                "const express = require('express');\nconst router = express.Router();\n{setup}\nrouter.post('/login', {first}passport.authenticate('local'), done);\nrouter.post(\n  '/saml/callback',\n  passport.authenticate('{strategy}', {{ session: false }}),\n  done,\n);\nmodule.exports = router;\n"
            );
            alerts(&[("routes/auth.js", source.as_str())])
        };
        let limiter = "loginLimiter, ";
        assert_eq!(file("", limiter, "saml"), ["routes/auth.js:5"]);
        // One limiter for the whole router.
        assert!(file("router.use(loginLimiter);", limiter, "saml").is_empty());
        // Reading a token that was given out before.
        assert!(file("", limiter, "jwt").is_empty());
        // Nothing here says that a limiter was meant to be there.
        assert!(file("", "", "saml").is_empty());
    }

    #[test]
    fn a_login_route_behind_a_limited_path_is_fine() {
        let auth = "const router = require('express').Router();\nrouter.post('/login', loginLimiter, passport.authenticate('local'), done);\nrouter.post('/saml', passport.authenticate('saml'), done);\nmodule.exports = router;\n";
        let app = |mount: &str| {
            let source = format!(
                "const express = require('express');\nconst auth = require('./auth');\nconst app = express();\n{mount}\n"
            );
            alerts(&[("app.js", source.as_str()), ("auth.js", auth)])
        };
        assert_eq!(app("app.use('/auth', auth);"), ["auth.js:3"]);
        assert!(app("app.use('/auth', limiter, auth);").is_empty());
        assert!(app("app.use('/auth', limiter);\napp.use('/auth', auth);").is_empty());
    }

    #[test]
    fn expensive_work_is_reported_and_cheap_work_is_not() {
        for costly in [
            "app.get('/f/:name', (req, res) => {\n  const file = path.join(dir, req.params.name);\n  res.sendFile(file);\n});",
            "app.get('/f/:name', (req, res) => {\n  fs.createReadStream(dir + req.params.name).pipe(res);\n});",
            "const { exec } = require('child_process');app.get('/ping', (req, res) => {\n  exec('uptime', (err, out) => res.send(out));\n});",
            "app.post('/hash', async (req, res) => {\n  res.send(await bcrypt.hash(req.body.text, 10));\n});",
            "app.post('/thumb', async (req, res) => {\n  res.send(await sharp(req.body.image).resize(10).toBuffer());\n});",
            "app.post('/photos', upload.single('photo'), (req, res) => {\n  res.json({ size: req.file.size });\n});",
            "app.get('/posts', async (req, res) => {\n  res.json(await prisma.post.findMany());\n});",
            "app.get('/posts', (req, res) => {\n  db.query('SELECT 1', (err, rows) => res.json(rows));\n});",
        ] {
            assert_eq!(express(costly), ["app.js:4"], "{costly}");
        }
        for cheap in [
            "app.get('/robots.txt', (req, res) => {\n  res.sendFile(path.join(__dirname, 'robots.txt'));\n});",
            "app.get('/', (req, res) => res.render('home', { title: 'Home' }));",
            "app.get('/old', (req, res) => res.redirect('/new'));",
            "app.get('/version', (req, res) => {\n  const m = /v(.*)/.exec(req.query.v);\n  res.send(m[1]);\n});",
            "app.get('/list', (req, res) => {\n  res.json(items.find((i) => i.id === req.query.id));\n});",
        ] {
            assert!(express(cheap).is_empty(), "{cheap}");
        }
    }

    #[test]
    fn middleware_is_not_a_handler() {
        let loads_user = "app.get('/x', async (req, res, next) => {\n  req.user = await db.users.findOne(req.query.id);\n  if (!req.user) return res.status(401).json({});\n  next();\n});";
        assert!(express(loads_user).is_empty());
        let overload = "app.use((req, res, next) => {\n  if (!busy()) return next();\n  res.status(503).sendFile(path.join(pages, req.path));\n});";
        assert!(express(overload).is_empty());
        // Passing an unknown request on does not make it middleware.
        let answers = "app.get('/x/:id', async (req, res, next) => {\n  const x = await db.items.findOne(req.params.id);\n  if (!x) return next();\n  res.json(x);\n});";
        assert_eq!(express(answers), ["app.js:4"]);
    }

    #[test]
    fn limiter_of_the_app_may_be_in_another_file() {
        let app = "const express = require('express');\nconst app = express();\nrequire('./security')(app);\napp.get('/posts', async (req, res) => {\n  res.json(await db.posts.all());\n});\n";
        let limiter = "const slow = require('express-rate-limit');\nmodule.exports = (app) => {\n  app.use(slow({ max: 100 }));\n};\n";
        let headers = "const helmet = require('helmet');\nmodule.exports = (app) => {\n  app.use(helmet());\n};\n";
        assert!(alerts(&[("app.js", app), ("security.js", limiter)]).is_empty());
        let open = [("app.js", app), ("security.js", headers)];
        assert_eq!(alerts(&open), ["app.js:4"]);
    }

    #[test]
    fn limiter_for_a_path_covers_only_that_path() {
        let lines = "app.use('/export/:type', limiter);\napp.get('/export/:type', async (req, res) => {\n  res.json(await db.pads.dump());\n});\napp.get('/pads', async (req, res) => {\n  res.json(await db.pads.all());\n});";
        assert_eq!(express(lines), ["app.js:8"]);
    }

    #[test]
    fn project_middleware_that_answers_429_is_a_limiter() {
        let middleware = "exports.delayLoading = function (req, res, next) {\n  if (seen.get(req.ip) > 10) return res.sendStatus(429);\n  next();\n};\nexports.addHeaders = function (req, res, next) {\n  res.set('X-A', 'b');\n  next();\n};\n";
        let controllers = "exports.resetPassword = async function (req, res) {\n  await user.reset(req.body.code);\n  res.json({});\n};\n";
        let routes = "const express = require('express');\nconst guard = require('./middleware');\nconst controllers = require('./controllers');\nmodule.exports = (app) => {\n  addRoute(app, 'post', '/reset', [guard.delayLoading], controllers.resetPassword);\n};\n";
        let open = routes.replace("delayLoading", "addHeaders");
        let files = |routes| {
            [
                ("middleware.js", middleware),
                ("controllers.js", controllers),
                ("routes.js", routes),
            ]
        };
        assert!(alerts(&files(routes)).is_empty());
        assert_eq!(alerts(&files(open.as_str())), ["controllers.js:1"]);
    }

    #[test]
    fn limiter_in_front_of_one_router_leaves_the_others_open() {
        let app = "import express from 'express';\nimport users from './routes/users';\nimport posts from './routes/posts';\nconst app = express();\napp.use('/users', apiLimiter, users);\napp.use('/posts', posts);\n";
        let router = "import { Router } from 'express';\nconst router = Router();\nrouter.get('/', async (req, res) => {\n  res.json(await db.rows.all());\n});\nexport default router;\n";
        let own = router.replace("router.get", "router.use(limiter);router.get");
        let files = |posts| {
            [
                ("app.ts", app),
                ("routes/users.ts", router),
                ("routes/posts.ts", posts),
            ]
        };
        assert_eq!(alerts(&files(router)), ["routes/posts.ts:3"]);
        assert!(alerts(&files(own.as_str())).is_empty());
    }

    #[test]
    fn ending_a_session_needs_no_limit() {
        let list =
            "app.get('/posts', async (req, res) => {\n  res.json(await db.posts.all());\n});";
        for path in ["/logout", "/2fa/status", "/setup/cancel/"] {
            assert!(express(&list.replace("/posts'", &format!("{path}'"))).is_empty());
        }
        for path in ["/logout/all-users", "/statuses"] {
            let open = list.replace("/posts'", &format!("{path}'"));
            assert_eq!(express(&open), ["app.js:4"], "{path}");
        }
    }

    #[test]
    fn admin_pages_are_left_out() {
        let list =
            "app.get('/posts', async (req, res) => {\n  res.json(await db.posts.all());\n});";
        assert_eq!(express(list), ["app.js:4"]);
        assert!(express(&list.replace("/posts'", "/admin/posts'")).is_empty());
        assert!(express(&list.replace("'/posts',", "'/posts', requireAdmin,")).is_empty());
        let inside = list.replace("=> {", "=> {\n  if (!req.user.isAdmin) return res.end();");
        assert!(express(&inside).is_empty());
        // Everyone can try to log in as an admin.
        let login = LOGIN.replace("'/login'", "'/admin/login'");
        assert_eq!(express(&login), ["app.js:4"]);
    }

    #[test]
    fn other_frameworks() {
        let hono = "import { Hono } from 'hono';\nconst app = new Hono();\napp.get('/posts', async (c) => {\n  return c.json(await db.posts.all());\n});\n";
        assert_eq!(alerts(&[("a.ts", hono)]), ["a.ts:3"]);
        let limited = hono.replace("'/posts',", "'/posts', rateLimiter({ limit: 5 }),");
        assert!(alerts(&[("a.ts", limited.as_str())]).is_empty());

        let koa = "const Router = require('@koa/router');\nconst router = new Router();\nrouter.post('/login', async (ctx) => {\n  ctx.body = await auth.verifyPassword(ctx.request.body);\n});\n";
        assert_eq!(alerts(&[("a.js", koa)]), ["a.js:3"]);
        let limited = koa.replace("'/login',", "'/login', ratelimit({ max: 5 }),");
        assert!(alerts(&[("a.js", limited.as_str())]).is_empty());

        let fastify = "import Fastify from 'fastify';\nconst server = Fastify();\nserver.post('/login', { schema }, async (request, reply) => {\n  return auth.verifyPassword(request.body);\n});\n";
        assert_eq!(alerts(&[("a.ts", fastify)]), ["a.ts:3"]);
        let limited = fastify.replace("{ schema }", "{ config: { rateLimit: { max: 5 } } }");
        assert!(alerts(&[("a.ts", limited.as_str())]).is_empty());
        let whole = fastify.replace("Fastify();", "Fastify();server.register(rateLimit);");
        assert!(alerts(&[("a.ts", whole.as_str())]).is_empty());
        let chosen = whole.replace("(rateLimit)", "(rateLimit, { global: false })");
        assert_eq!(alerts(&[("a.ts", chosen.as_str())]), ["a.ts:3"]);
    }

    #[test]
    fn next_js_routes() {
        let login = "import { verifyPassword } from '@/lib/auth';\nexport async function POST(request: Request) {\n  const body = await request.json();\n  return Response.json(await verifyPassword(body));\n}\n";
        let path = "src/app/api/(auth)/login/route.ts";
        assert_eq!(alerts(&[(path, login)]), [format!("{path}:2")]);
        // The same function elsewhere is not a route.
        assert!(alerts(&[("src/lib/login.ts", login)]).is_empty());
        let limited = login.replace(
            "  const body",
            "  if (!(await ratelimit.limit(ip)).success) return tooMany();\n  const body",
        );
        assert!(alerts(&[(path, limited.as_str())]).is_empty());

        let upload = "import formidable from 'formidable';\nasync function save(req, res) {\n  const form = formidable({});\n  await form.parse(req);\n  res.end();\n}\nexport default async function handler(req, res) {\n  if (req.method === 'POST') await save(req, res);\n}\n";
        assert_eq!(
            alerts(&[("pages/api/files/index.js", upload)]),
            ["pages/api/files/index.js:2"]
        );
        let middleware = "import { NextResponse } from 'next/server';\nexport async function middleware(request) {\n  const { success } = await ratelimit.limit(request.ip);\n  return success ? NextResponse.next() : new NextResponse('', { status: 429 });\n}\n";
        let files = [
            ("pages/api/files/index.js", upload),
            ("middleware.js", middleware),
        ];
        assert!(alerts(&files).is_empty());
    }

    #[test]
    fn projects_without_a_server_get_nothing() {
        let source = format!("const app = makeApp();\n{LOGIN}\n");
        assert!(alerts(&[("app.js", source.as_str())]).is_empty());
        let served = format!("const express = require('express');\n{source}");
        assert_eq!(alerts(&[("app.js", served.as_str())]), ["app.js:3"]);
        assert!(alerts(&[("scripts/app.js", served.as_str())]).is_empty());
    }

    #[test]
    fn a_graphql_server_needs_a_limit_for_nested_queries() {
        let found = |files: &[(&str, &str)]| alerts_of("graphql-no-depth-limit", files, None);
        let open = "import { ApolloServer } from '@apollo/server';\n// new ApolloServer({})\nconst server = new ApolloServer({ typeDefs, resolvers });\n";
        assert_eq!(found(&[("src/api.ts", open)]), ["src/api.ts:3"]);
        assert!(found(&[("tests/api.ts", open)]).is_empty());
        let limited = open.replace("{ typeDefs", "{ validationRules: [depthLimit(8)], typeDefs");
        assert!(found(&[("src/api.ts", limited.as_str())]).is_empty());
        // The limit may be in another file, but only in one about GraphQL.
        let rules = "import { GraphQLError } from 'graphql';\nexport const maxDepth = 8;\n";
        assert!(found(&[("src/api.ts", open), ("src/rules.ts", rules)]).is_empty());
        let tree = "export const maxDepth = 8;\n";
        assert_eq!(
            found(&[("src/api.ts", open), ("src/tree.ts", tree)]),
            ["src/api.ts:3"]
        );
        let client = "import { ApolloClient } from '@apollo/client';\nnew ApolloClient({ uri });\n";
        assert!(found(&[("src/app.ts", client)]).is_empty());
    }

    #[test]
    fn many_alerts_are_cut_to_the_most_useful() {
        let mut lines = String::new();
        for n in 0..40 {
            lines.push_str(&format!(
                "app.get('/a{n}', async (req, res) => res.json(await db.a{n}.all()));\n"
            ));
        }
        let found = express(&format!("{lines}{LOGIN}"));
        assert_eq!(found.len(), super::MAX_ALERTS);
        assert!(found.contains(&"app.js:44".to_owned()));
    }

    #[test]
    fn a_scan_of_one_file_sees_the_limiter_of_another() {
        let app = "const express = require('express');\nconst app = express();\nrequire('./limits')(app);\napp.get('/posts', async (req, res) => {\n  res.json(await db.posts.all());\n});\n";
        let limits = "module.exports = (app) => app.use(limiter);\n";
        let selected = ["app.js".to_owned()];
        let files = [("app.js", app), ("limits.js", limits)];
        assert!(alerts_in(&files, Some(&selected)).is_empty());
        let open = [
            ("app.js", app),
            ("limits.js", "module.exports = () => {};\n"),
        ];
        assert_eq!(alerts_in(&open, Some(&selected)), ["app.js:4"]);
    }
}
