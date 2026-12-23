//! express-openapi and koa-openapi, which register the operations of an OpenAPI
//! document or of a folder: the path of a file is the path of a route, and each
//! file gives a function per method with its part of the document on it.
//!
//! Other libraries that work this way are named under needs_look.

use std::rc::Rc;

use serde_json::json;

use super::handler::reply_map;
use super::interp::{from_json, Js};
use super::loaders::stem_of;
use super::routers::{flat, verb};
use crate::ast::Nd;
use crate::langs::script::graph::Router;
use crate::langs::script::pattern::Pattern;
use crate::langs::script::silent::imported;
use crate::langs::script::value::{short, Val};
use crate::langs::script::{clean_path, dir_of};
use crate::NeedsLook;

const READ: &[&str] = &["express-openapi", "koa-openapi"];
/// Middleware in any part of the document.
const MORE: &str = "x-express-openapi-additional-middleware";
/// Set once the options of one of the libraries were read.
const DONE: &str = "openapi:read";

/// Libraries with the same idea that are not followed, with a word that a file
/// must have if the library has other uses as well.
const OTHERS: &[(&str, &str)] = &[
    ("openapi-backend", ""),
    ("express-openapi-validator", "operationHandlers"),
    ("swagger-tools", "swaggerRouter"),
    ("oas-tools", ""),
    ("@oas-tools/core", ""),
    ("openapi-framework", ""),
    ("exegesis", ""),
    ("exegesis-express", ""),
    ("exegesis-koa", ""),
    ("swagger-routes-express", ""),
    ("swagger-node-runner", ""),
    ("swagger-express-mw", ""),
    ("swagger-hapi", ""),
    ("fastify-openapi-glue", ""),
    ("express-file-routing", ""),
    ("express-automatic-routes", ""),
    ("express-enrouten", ""),
];

/// One path with the module that answers it.
struct Item {
    /// As written, with {id}.
    path: String,
    module: Val,
    /// The file of the module, when it is known.
    file: Option<String>,
}

/// The API document and what is asked of it for every operation.
struct Doc {
    whole: Val,
    /// Names of schemas that another document has too.
    renamed: Vec<(String, String)>,
}

impl Js {
    /// initialize({ app, apiDoc, paths, operations })
    pub(super) fn openapi_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if !READ.contains(&pkg) || name.rsplit('.').next() != Some("initialize") || self.following()
        {
            return None;
        }
        let nd = at?;
        self.shared
            .borrow_mut()
            .insert(DONE.to_owned(), Val::Bool(true));
        let options = args.first().cloned().unwrap_or(Val::Nothing);
        let app = options.entry("app").or_else(|| options.entry("router"));
        let Some(router) = app.and_then(|app| self.as_router(&app)) else {
            self.doubt(
                nd,
                "The application these operations are added to could not be followed.",
            );
            return Some(Val::opaque(at));
        };
        self.registered(at);
        let from = nd.f.rel.clone();
        let given = options.entry("apiDoc").unwrap_or(Val::Nothing);
        let doc = self.api_doc(&given, &from);
        let bases = doc.as_ref().and_then(base_paths);
        if bases.is_none() {
            self.doubt(
                nd,
                "The base path of the API document is not known; its routes are listed without it.",
            );
        }
        let bases = bases.unwrap_or_else(|| vec![String::new()]);
        let doc = self.keep_doc(doc.unwrap_or(Val::Nothing));

        let paths = options.entry("paths").unwrap_or(Val::Nothing);
        for one in flat(&[paths]) {
            for item in self.path_items(&one, &options, nd) {
                self.path_item(&router, &item, &doc, &options, &bases, nd);
            }
        }
        if let Some(operations) = options.entry("operations") {
            self.by_operation_id(&router, &operations, &doc, &options, &bases, nd);
        }

        if options.entry("exposeApiDocs").and_then(|e| e.truthy()) != Some(false) {
            let own = options.entry("docsPath").filter(|d| !d.is_nothing());
            let own = match own {
                Some(path) => self.path_text(&path),
                None => Ok("/api-docs".to_owned()),
            };
            for base in &bases {
                let path = own.clone().map(|own| format!("{base}{own}"));
                let sent = Val::shaped(json!({"type": "object"}));
                let answer = reply_map(
                    Some(sent),
                    Some(Val::Num(200.0)),
                    Some("application/json".to_owned()),
                );
                let methods = vec!["GET".to_owned()];
                self.add_route(&router, methods, vec![path], vec![answer], None, at);
            }
        }
        Some(Val::opaque(at))
    }

    /// Something that is not known about the call. It is told even where the
    /// call gives other routes.
    fn doubt(&self, nd: &Nd, reason: &str) {
        let (file, line) = Js::place_of(Some(nd));
        let look = NeedsLook {
            file,
            line,
            text: short(nd.text()),
            reason: reason.to_owned(),
        };
        let mut doubts = self.doubts.borrow_mut();
        if !doubts.contains(&look) {
            doubts.push(look);
        }
    }

    /// The document itself: an object, the name of a file, or YAML.
    fn api_doc(&self, given: &Val, from: &str) -> Option<Val> {
        let val = self.plain_module(given);
        let Some(text) = val.as_str() else {
            return matches!(val, Val::Map(_)).then_some(val);
        };
        if !text.contains('\n') {
            let file = self
                .near(&text, from)
                .into_iter()
                .find(|p| self.project.sources.contains(p) || self.project.file(p).is_some())?;
            if let Some(text) = self.project.sources.text(&file).filter(|_| is_yaml(&file)) {
                return crate::parse_spec(text).ok().map(|doc| from_json(&doc));
            }
            let file = self.project.file(&file).unwrap_or(file);
            let val = self.module_value(&file);
            return matches!(val, Val::Map(_)).then_some(val);
        }
        crate::parse_spec(&text).ok().map(|doc| from_json(&doc))
    }

    /// Where a path may lead that starts at the folder the program runs in:
    /// the package, the repository, or else the folder of the file.
    fn near(&self, text: &str, from: &str) -> Vec<String> {
        if let Some(rooted) = text.strip_prefix('/') {
            return clean_path(rooted).into_iter().collect();
        }
        let package = self
            .project
            .package_of(from)
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default();
        [package.as_str(), "", dir_of(from)]
            .iter()
            .filter_map(|dir| clean_path(&format!("{dir}/{text}")))
            .collect()
    }

    /// A folder, also when the name is that of the built program.
    fn folder_near(&self, text: &str, from: &str) -> Option<String> {
        let near = self.near(text, from);
        let source = |path: &String| {
            let parts: Vec<&str> = path.split('/').collect();
            let built = parts
                .iter()
                .position(|p| matches!(*p, "dist" | "build" | "lib" | "out"))?;
            let with = |new: &[&str]| {
                [&parts[..built], new, &parts[built + 1..]]
                    .concat()
                    .join("/")
            };
            Some([with(&["src"]), with(&[])])
        };
        let built: Vec<String> = near.iter().filter_map(source).flatten().collect();
        near.into_iter()
            .chain(built)
            .find(|dir| self.project.sources.is_dir(dir))
    }

    /// What a module gives when it is imported as a whole.
    fn plain_module(&self, val: &Val) -> Val {
        match val {
            Val::Module(id) => match self.export_of(*id, "default") {
                Some(inner) if !matches!(inner, Val::Module(_)) => inner,
                _ => Val::map(self.module_map(*id)),
            },
            other => match other.entry("default") {
                Some(inner) if !inner.is_nothing() => inner,
                _ => other.clone(),
            },
        }
    }

    /// Learn the schemas and logins of a document.
    fn keep_doc(&self, whole: Val) -> Doc {
        self.learn_security(&whole);
        let mut renamed = Vec::new();
        let tables = [
            whole.entry("components").and_then(|c| c.entry("schemas")),
            whole.entry("definitions"),
        ];
        let all: Vec<(String, Val)> = tables
            .into_iter()
            .flatten()
            .flat_map(|t| t.entries())
            .collect();
        let mut free = Vec::new();
        for (name, schema) in all {
            let mut own = name.clone();
            let mut number = 2;
            while self
                .shared
                .borrow()
                .get(&format!("schema:{own}"))
                .is_some_and(|known| known.to_json() != schema.to_json())
            {
                own = format!("{name}{number}");
                number += 1;
            }
            if own != name {
                renamed.push((name, own.clone()));
            }
            free.push((own, schema));
        }
        for (name, schema) in free {
            let schema = with_names(&schema, &renamed, 0);
            self.shared
                .borrow_mut()
                .insert(format!("schema:{name}"), schema);
        }
        Doc { whole, renamed }
    }

    /// The paths behind one entry of the list: a folder, or { path, module }.
    fn path_items(&self, one: &Val, options: &Val, nd: &Nd) -> Vec<Item> {
        if let Val::OneOf(all) = one {
            return all
                .iter()
                .flat_map(|v| self.path_items(v, options, nd))
                .collect();
        }
        if let Some(text) = one.as_str() {
            return self.folder_items(&text, options, nd);
        }
        let path = one.entry("path").and_then(|p| p.as_str());
        let (Some(path), Some(module)) = (path, one.entry("module")) else {
            if !one.is_nothing() {
                self.doubt(nd, "Part of the list of paths is only known at run time.");
            }
            return Vec::new();
        };
        let file = match &module {
            Val::Module(id) => Some(self.module_at(*id).rel.clone()),
            _ => None,
        };
        vec![Item { path, module, file }]
    }

    fn folder_items(&self, text: &str, options: &Val, nd: &Nd) -> Vec<Item> {
        let Some(dir) = self.folder_near(text, &nd.f.rel) else {
            self.doubt(nd, "The folder with the paths was not found.");
            return Vec::new();
        };
        let set = |key: &str| options.entry(key).filter(|v| !v.is_nothing());
        let mut files = self.project.sources.below(&dir);
        if let Some(glob) = set("routesGlob") {
            // What is built as .js may be written in another language.
            let named = glob.as_str().and_then(|glob| {
                let mut found = self.project.sources.matching(&format!("{dir}/{glob}"))?;
                if let Some(stem) = glob.strip_suffix(".js") {
                    for end in ["ts", "mjs", "cjs"] {
                        let more = format!("{dir}/{stem}.{end}");
                        found.extend(self.project.sources.matching(&more)?);
                    }
                }
                Some(found)
            });
            match named {
                Some(named) => files.retain(|f| named.contains(f)),
                None => self.doubt(nd, "Which files of the folder are paths is not known."),
            }
        }
        let rule = |key: &str| {
            let val = set(key)?;
            let Val::Regex(text) = &val else {
                self.doubt(nd, "Which files of the folder are paths is not known.");
                return None;
            };
            Pattern::read(text, &self.flags_of(text))
        };
        let index = rule("routesIndexFileRegExp");
        let ignored = rule("pathsIgnore");
        let mut out = Vec::new();
        for file in files {
            let local = file.strip_prefix(&format!("{dir}/")).unwrap_or(&file);
            let Some(stem) = stem_of(local) else { continue };
            let path = match &index {
                None => stem.strip_suffix("index").unwrap_or(stem).to_owned(),
                Some(rule) => {
                    let cut = |name: &str| {
                        let fits = rule.places(name, 1)?;
                        let whole = &fits.first()?.whole;
                        Some(name.replacen(whole.as_str(), "", 1))
                    };
                    cut(local)
                        .or_else(|| cut(&format!("{stem}.js")))
                        .unwrap_or_else(|| local.to_owned())
                }
            };
            let path = format!("/{path}");
            let left_out = ignored
                .as_ref()
                .and_then(|rule| rule.places(&path, 1))
                .is_some_and(|fits| !fits.is_empty());
            if left_out {
                continue;
            }
            let module = self.module_value(&file);
            out.push(Item {
                path,
                module,
                file: Some(file),
            });
        }
        if out.is_empty() {
            self.doubt(nd, "No file with a path was found in this folder.");
        }
        out
    }

    /// Every method of one path.
    fn path_item(
        &self,
        router: &Rc<Router>,
        item: &Item,
        doc: &Doc,
        options: &Val,
        bases: &[String],
        nd: &Nd,
    ) {
        let mut module = self.plain_module(&item.module);
        if let Val::Func(func) = &module {
            // module.exports = function (store) { return { GET, POST }; }
            let given = options.entry("dependencies").unwrap_or(Val::Nothing);
            let args = self
                .params_of(&func.nd)
                .iter()
                .map(|p| {
                    given
                        .entry(p.pattern.text())
                        .unwrap_or_else(|| Val::opaque(None))
                })
                .collect();
            module = self.plain_module(&self.call_val(&module, args, Some(nd)));
        }
        let stated = doc.path(&item.path);
        let entries = module.entries();
        let mut handlers: Vec<(String, Val)> = Vec::new();
        for (key, val) in &entries {
            if let Some(method) = method_of(key) {
                if !handlers.iter().any(|(m, _)| *m == method) {
                    handlers.push((method, val.clone()));
                }
            }
        }
        for (key, operation) in stated.iter().flat_map(Val::entries) {
            let id = operation.entry("operationId").and_then(|i| i.as_str());
            if let (Some(method), Some(id)) = (method_of(&key), id) {
                let named = module.entry(&id);
                if let Some(val) = named.filter(|_| !handlers.iter().any(|(m, _)| *m == method)) {
                    handlers.push((method, val));
                }
            }
        }
        if handlers.is_empty() && !matches!(module, Val::Map(_)) {
            let reason = "The operations of this path could not be read.";
            match &item.file {
                Some(file) => self.look_at(file, 1, &item.path, reason),
                None => self.doubt(nd, reason),
            }
            return;
        }
        let shared: Vec<Val> = [stated.as_ref(), Some(&module)]
            .into_iter()
            .flatten()
            .filter_map(|v| v.entry("parameters"))
            .flat_map(|p| p.items())
            .collect();
        for (method, handler) in handlers {
            let own = self.doc_on(&handler, nd).or_else(|| {
                let word = method.to_ascii_lowercase();
                stated.as_ref().and_then(|s| s.entry(&word))
            });
            let mut before = Vec::new();
            for part in [
                Some(&doc.whole),
                stated.as_ref(),
                Some(&module),
                own.as_ref(),
            ] {
                before.extend(
                    part.and_then(|p| p.entry(MORE))
                        .map(|m| flat(&[m]))
                        .unwrap_or_default(),
                );
            }
            let route = Operation {
                path: &item.path,
                method,
                handler,
                before,
                file: item.file.clone(),
            };
            let options = self.operation_doc(own.as_ref(), &shared, doc, options, &item.path);
            self.operation(router, route, options, bases, nd);
        }
    }

    /// operations: { listLamps, addLamp: [check, addLamp] }, by the names the
    /// document gives them.
    fn by_operation_id(
        &self,
        router: &Rc<Router>,
        operations: &Val,
        doc: &Doc,
        options: &Val,
        bases: &[String],
        nd: &Nd,
    ) {
        let operations = self.plain_module(operations);
        let paths = doc.whole.entry("paths").map(|p| p.entries());
        let known = matches!(operations, Val::Map(_));
        let Some(paths) = paths.filter(|_| known) else {
            self.doubt(
                nd,
                "The document or the operations given here are only known at run time.",
            );
            return;
        };
        for (path, stated) in paths {
            let shared = stated
                .entry("parameters")
                .map(|p| p.items())
                .unwrap_or_default();
            for (key, own) in stated.entries() {
                let Some(method) = method_of(&key) else {
                    continue;
                };
                let id = own.entry("operationId").and_then(|i| i.as_str());
                let Some(handler) = id.and_then(|id| operations.entry(&id)) else {
                    continue;
                };
                let route = Operation {
                    path: &path,
                    method,
                    handler,
                    before: Vec::new(),
                    file: None,
                };
                let options = self.operation_doc(Some(&own), &shared, doc, options, &path);
                self.operation(router, route, options, bases, nd);
            }
        }
    }

    fn operation(
        &self,
        router: &Rc<Router>,
        route: Operation,
        options: Option<Val>,
        bases: &[String],
        nd: &Nd,
    ) {
        let mut handlers = route.before;
        handlers.extend(flat(&[route.handler]));
        let place = match handlers.last() {
            Some(Val::Func(func)) => Some((func.nd.f.rel.clone(), func.nd.line())),
            _ => route.file.map(|file| (file, 1)),
        };
        let local = route.path.replace('{', ":").replace('}', "");
        let paths = bases
            .iter()
            .map(|base| {
                let whole = format!("{base}/{}", local.trim_matches('/'));
                Ok(match whole.trim_end_matches('/') {
                    "" => "/".to_owned(),
                    rest => rest.to_owned(),
                })
            })
            .collect();
        self.add_route_at(
            router,
            vec![route.method],
            paths,
            handlers,
            options,
            Some(nd),
            place,
        );
    }

    /// GET.apiDoc = { .. }, on the function or on the list with middleware, or
    /// on the last function of the list.
    fn doc_on(&self, handler: &Val, nd: &Nd) -> Option<Val> {
        let own = match handler {
            Val::List(items) => self.put_on(handler, "apiDoc").or_else(|| {
                let last = items.borrow().last().cloned()?;
                Some(self.get(&last, "apiDoc", Some(nd)))
            })?,
            other => self.get(other, "apiDoc", Some(nd)),
        };
        if let Some(text) = own.as_str() {
            // An operation alone is no document yet.
            let mut whole = "openapi: 3.0.0\npaths:\n  /x:\n    get:\n".to_owned();
            for line in text.lines() {
                whole.push_str(&format!("      {line}\n"));
            }
            let read = crate::parse_spec(&whole).ok()?;
            return Some(from_json(read.get("paths")?.get("/x")?.get("get")?));
        }
        matches!(own, Val::Map(_)).then_some(own)
    }

    /// What the document says about an operation, in the form read_openapi has.
    fn operation_doc(
        &self,
        own: Option<&Val>,
        shared: &[Val],
        doc: &Doc,
        options: &Val,
        path: &str,
    ) -> Option<Val> {
        let own = own.cloned().unwrap_or_else(|| Val::map(Vec::new()));
        let mut out: Vec<(String, Val)> = own
            .entries()
            .into_iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "parameters" | "responses" | "requestBody" | "security"
                )
            })
            .collect();
        let mimes = |key: &str| {
            let list = own.entry(key).or_else(|| doc.whole.entry(key));
            let list = list.map(|l| l.items()).unwrap_or_default();
            let named: Vec<String> = list.iter().filter_map(Val::as_str).collect();
            named
        };
        // The parameters of the operation count more than those of its path.
        let mut params: Vec<Val> = Vec::new();
        let given = own
            .entry("parameters")
            .map(|p| p.items())
            .unwrap_or_default();
        for param in given.iter().chain(shared) {
            let param = doc.behind(param);
            let same = |a: &Val| {
                let word = |v: &Val, key: &str| v.entry(key).and_then(|w| w.as_str());
                word(a, "name") == word(&param, "name") && word(a, "in") == word(&param, "in")
            };
            if !params.iter().any(same) {
                params.push(param);
            }
        }
        let (params, body) = plain_params(params, &mimes("consumes"));
        if !params.is_empty() {
            out.push(("parameters".to_owned(), Val::list(params)));
        }
        let body = own.entry("requestBody").map(|b| doc.behind(&b)).or(body);
        out.extend(body.map(|b| ("requestBody".to_owned(), b)));
        if let Some(replies) = own.entry("responses") {
            let mime = mimes("produces").into_iter().next();
            let mime = mime.unwrap_or_else(|| "application/json".to_owned());
            let replies = replies
                .entries()
                .into_iter()
                .map(|(status, reply)| (status, plain_reply(&doc.behind(&reply), &mime)))
                .collect();
            out.push(("responses".to_owned(), Val::map(replies)));
        }
        let by_path = || {
            let rules = options.entry("pathSecurity")?.items();
            rules.iter().rev().find_map(|rule| {
                let pair = rule.items();
                let Some(Val::Regex(text)) = pair.first() else {
                    return None;
                };
                let fits = Pattern::read(text, &self.flags_of(text))?.places(path, 1)?;
                (!fits.is_empty()).then(|| pair.get(1).cloned())?
            })
        };
        let security = own
            .entry("security")
            .or_else(by_path)
            .or_else(|| doc.whole.entry("security"));
        // An empty list says that no login is needed.
        if let Some(security) = security.filter(|s| !s.items().is_empty()) {
            out.push(("security".to_owned(), security));
        }
        if out.is_empty() {
            return None;
        }
        let out = with_names(&Val::map(out), &doc.renamed, 0);
        Some(Val::map(vec![("%openapi".to_owned(), out)]))
    }

    /// Files that hand their routes to a library that is not followed, and
    /// files whose call to a known one was never reached.
    pub(super) fn unread_documents(&self) {
        let done = self.shared.borrow().contains_key(DONE);
        for (file, text) in &self.project.sources.texts {
            if stem_of(file).is_none() {
                continue;
            }
            let missed = READ
                .iter()
                .filter(|_| !done)
                .map(|name| (*name, "initialize"));
            for (name, word) in OTHERS.iter().copied().chain(missed) {
                if !text.contains(word) {
                    continue;
                }
                let Some((line, text)) = imported(text, &[name], false) else {
                    continue;
                };
                let look = NeedsLook {
                    file: file.clone(),
                    line,
                    text: text.chars().take(200).collect(),
                    reason: format!(
                        "The routes that {name} registers from a document or a folder were not read."
                    ),
                };
                self.needs.borrow_mut().push(look);
            }
        }
    }
}

struct Operation<'a> {
    path: &'a str,
    method: String,
    handler: Val,
    before: Vec<Val>,
    file: Option<String>,
}

impl Doc {
    fn path(&self, path: &str) -> Option<Val> {
        let paths = self.whole.entry("paths")?;
        paths.entry(path)
    }

    /// What a reference to a shared parameter, answer or body stands for.
    fn behind(&self, val: &Val) -> Val {
        let Some(target) = val.entry("$ref").and_then(|r| r.as_str()) else {
            return val.clone();
        };
        let Some(inner) = target.strip_prefix("#/") else {
            return val.clone();
        };
        inner
            .split('/')
            .try_fold(self.whole.clone(), |at, key| at.entry(key))
            .unwrap_or_else(|| val.clone())
    }
}

fn is_yaml(file: &str) -> bool {
    [".yml", ".yaml"].iter().any(|end| file.ends_with(end))
}

/// GET, get and del.
fn method_of(key: &str) -> Option<String> {
    if key == "del" {
        return Some("DELETE".to_owned());
    }
    let plain = key == key.to_ascii_lowercase() || key == key.to_ascii_uppercase();
    verb(&key.to_ascii_lowercase()).filter(|m| {
        plain
            && matches!(
                m.as_str(),
                "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS"
            )
    })
}

/// The path in front of all routes: basePath of Swagger 2, or the path in the
/// address of each server. None when it is there and not known.
fn base_paths(doc: &Val) -> Option<Vec<String>> {
    if let Some(base) = doc.entry("basePath").filter(|b| !b.is_nothing()) {
        return Some(vec![base.as_str()?.trim_end_matches('/').to_owned()]);
    }
    let Some(servers) = doc.entry("servers").filter(|s| !s.is_nothing()) else {
        return Some(vec![String::new()]);
    };
    let mut out: Vec<String> = Vec::new();
    for server in servers.items() {
        let url = server.entry("url")?.as_str()?;
        let path = match url.split_once("://") {
            Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
            None => url.as_str(),
        };
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let path = path.trim_start_matches("./").trim_matches('/');
        let base = match path {
            "" => String::new(),
            path => format!("/{}", path.replace('{', ":").replace('}', "")),
        };
        if !out.contains(&base) {
            out.push(base);
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    Some(out)
}

/// The same value with other names for schemas that are used by two documents.
fn with_names(val: &Val, names: &[(String, String)], depth: u32) -> Val {
    if names.is_empty() || depth > 40 {
        return val.clone();
    }
    match val {
        Val::Map(_) => Val::map(
            val.entries()
                .into_iter()
                .map(|(key, val)| {
                    let new = val.as_str().filter(|_| key == "$ref").and_then(|target| {
                        let (start, name) = target.rsplit_once('/')?;
                        let (_, new) = names.iter().find(|(old, _)| old == name)?;
                        Some(Val::str(format!("{start}/{new}")))
                    });
                    let new = new.unwrap_or_else(|| with_names(&val, names, depth + 1));
                    (key, new)
                })
                .collect(),
        ),
        Val::List(items) => {
            let items = items.borrow().clone();
            Val::list(
                items
                    .iter()
                    .map(|v| with_names(v, names, depth + 1))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// Parameters of Swagger 2 have their type beside the name, and the body and the
/// fields of a form are among them.
fn plain_params(params: Vec<Val>, consumes: &[String]) -> (Vec<Val>, Option<Val>) {
    const OWN: [&str; 6] = [
        "name",
        "in",
        "required",
        "description",
        "collectionFormat",
        "allowEmptyValue",
    ];
    let mut out = Vec::new();
    let mut body = None;
    let mut fields = Vec::new();
    let mut needed = Vec::new();
    let mut files = false;
    let content = |mimes: &[String], schema: Val, required: Val| {
        let schema = Val::map(vec![("schema".to_owned(), schema)]);
        let content = mimes.iter().map(|m| (m.clone(), schema.clone())).collect();
        Val::map(vec![
            ("required".to_owned(), required),
            ("content".to_owned(), Val::map(content)),
        ])
    };
    for param in params {
        let word = |key: &str| param.entry(key).and_then(|v| v.as_str());
        let schema = param.entry("schema").unwrap_or_else(|| {
            let mut own = param.entries();
            own.retain(|(key, _)| !OWN.contains(&key.as_str()));
            Val::map(own)
        });
        let required = param.entry("required").unwrap_or(Val::Bool(false));
        match word("in").as_deref() {
            Some("body") => {
                let json = ["application/json".to_owned()];
                let mimes = if consumes.is_empty() {
                    &json[..]
                } else {
                    consumes
                };
                body = Some(content(mimes, schema, required));
            }
            Some("formData") => {
                let Some(name) = word("name") else { continue };
                if required.as_bool() == Some(true) {
                    needed.push(Val::str(&name));
                }
                let file = word("type").as_deref() == Some("file");
                files |= file;
                let schema = if file {
                    from_json(&json!({"type": "string", "format": "binary"}))
                } else {
                    schema
                };
                fields.push((name, schema));
            }
            _ => {
                let mut own = param.entries();
                own.retain(|(key, _)| OWN.contains(&key.as_str()));
                own.push(("schema".to_owned(), schema));
                out.push(Val::map(own));
            }
        }
    }
    if !fields.is_empty() {
        let mut forms: Vec<String> = consumes
            .iter()
            .filter(|m| !m.contains("json"))
            .cloned()
            .collect();
        if forms.is_empty() {
            let form = if files {
                "multipart/form-data"
            } else {
                "application/x-www-form-urlencoded"
            };
            forms.push(form.to_owned());
        }
        let required = Val::Bool(!needed.is_empty());
        let mut schema = vec![
            ("type".to_owned(), Val::str("object")),
            ("properties".to_owned(), Val::map(fields)),
        ];
        if !needed.is_empty() {
            schema.push(("required".to_owned(), Val::list(needed)));
        }
        body = Some(content(&forms, Val::map(schema), required));
    }
    (out, body)
}

/// Answers of Swagger 2 have the schema beside the description.
fn plain_reply(reply: &Val, mime: &str) -> Val {
    let Some(schema) = reply.entry("schema") else {
        return reply.clone();
    };
    let mut out = reply.entries();
    out.retain(|(key, _)| key != "schema");
    let schema = Val::map(vec![("schema".to_owned(), schema)]);
    out.push((
        "content".to_owned(),
        Val::map(vec![(mime.to_owned(), schema)]),
    ));
    Val::map(out)
}
