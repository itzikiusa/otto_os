//! Turns a registered route into operations.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::Js;
use super::login::{alternatives, any, Way};
use super::paths::{self, Dialect, Form};
use super::routers::{flat, is_static};
use crate::ast::Nd;
use crate::langs::script::graph::{join_trim, Flat, Route, Router, RouterData, Rules};
use crate::langs::script::op_path;
use crate::langs::script::record::{both, merge_replies, string_schema, Record};
use crate::langs::script::value::{Func, Http, Slot, Val};
use crate::model::{
    is_unknown_schema, unknown_schema, Auth, Body, Op, Param, Place, Reply, Request, Scheme,
};

/// Headers every client sends; OpenAPI does not take some of them as parameters.
const COMMON_HEADERS: &[&str] = &[
    "accept",
    "authorization",
    "content-type",
    "content-length",
    "cookie",
    "host",
    "user-agent",
    "origin",
    "referer",
    "connection",
    "accept-encoding",
    "accept-language",
    "cache-control",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-real-ip",
    "forwarded",
    "te",
    "upgrade",
    "sec-websocket-protocol",
    "if-none-match",
    "if-modified-since",
];

/// What is stated about an operation besides its request and replies.
#[derive(Default, Clone)]
pub(super) struct Info {
    pub framework: String,
    pub file: String,
    pub line: u32,
    pub handler: String,
    pub operation_id: Option<String>,
    pub tags: Vec<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub deprecated: bool,
    /// Replies the code declares.
    pub replies: Vec<Reply>,
    /// A login the documentation in the code states.
    pub security: Option<Auth>,
    pub notes: Vec<String>,
}

impl Info {
    pub fn say(&mut self, key: &str, val: &Val) {
        match key {
            "tags" => {
                for tag in val.items().iter().filter_map(Val::as_str) {
                    if !self.tags.contains(&tag) {
                        self.tags.push(tag);
                    }
                }
            }
            "summary" => self.summary = val.as_str().or(self.summary.take()),
            "description" => self.description = val.as_str().or(self.description.take()),
            "operationId" => self.operation_id = val.as_str().or(self.operation_id.take()),
            "deprecated" => self.deprecated |= val.as_bool() == Some(true),
            _ => {}
        }
    }
}

/// A route given by something else than a call on a router.
pub(super) struct Direct<'a> {
    /// How its handler is run.
    pub framework: &'static str,
    /// What the operation is said to belong to.
    pub label: &'static str,
    pub method: &'a str,
    pub file: String,
    pub line: u32,
    pub forms: &'a [Form],
    pub handler: Val,
    pub before: Vec<Val>,
    pub options: Option<Val>,
    pub notes: Vec<String>,
}

/// How a handler of some framework is run.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Kind {
    pub family: &'static str,
    /// The returned value is the answer.
    pub returns: bool,
    pub status: i64,
}

pub(super) fn kind_of(framework: &str) -> Kind {
    let (family, returns) = match framework {
        "koa" => ("koa", false),
        "fastify" => ("fastify", true),
        "hono" => ("hono", true),
        "hapi" => ("hapi", true),
        "nitro" | "nuxt" => ("nitro", true),
        "elysia" => ("elysia", true),
        "sveltekit" => ("svelte", true),
        "remix" => ("remix", true),
        "adonis" => ("adonis", true),
        "next" => ("next", true),
        // Cloudflare's functions get one object with the request in it.
        "worker" => ("svelte", true),
        "restify" => ("restify", false),
        _ => ("express", false),
    };
    Kind {
        family,
        returns,
        status: 200,
    }
}

/// A host with parameters as a template: :tenant.example is {tenant}.example.
fn template_of(host: &str) -> String {
    host.split('.')
        .map(|part| match part.strip_prefix(':') {
            Some(name) => format!("{{{name}}}"),
            None => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The parameters of a template, in order.
/// Whether an optional parameter of hapi shares its segment with text, as in
/// /a{more?}/b: it is an empty text then instead of missing.
fn beside_text(path: &str, name: &str) -> bool {
    let part = format!("{{{name}?}}");
    path.split('/').any(|s| s.contains(&part) && s != part)
}

/// Names of the path the address being described does not have.
pub(super) const ABSENT: &str = "path:absent";

pub(super) fn names_of(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in path.split('{').skip(1) {
        if let Some((name, _)) = piece.split_once('}') {
            if !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// A slash alone stands for the group itself.
fn join_group(base: &str, path: &str) -> String {
    if path.is_empty() || path == "/" {
        return if base.is_empty() {
            path.to_owned()
        } else {
            base.to_owned()
        };
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// The two parts as they are; only a slash between them is added.
fn join_exact(base: &str, path: &str) -> String {
    if path.is_empty() || path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

pub(super) fn rules_of(framework: &str) -> Rules {
    Rules {
        ordered: !matches!(framework, "fastify" | "hapi" | "restify"),
        join: if matches!(framework, "express" | "generic") {
            join_trim
        } else if framework == "elysia" {
            join_exact
        } else {
            join_group
        },
    }
}

impl Js {
    /// The major version of a library a file is written for.
    pub fn major(&self, file: &str, library: &str) -> Option<u32> {
        self.project
            .version_of(file, library)?
            .trim_start_matches(|c: char| !c.is_ascii_digit())
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    }

    fn dialect(&self, framework: &str, file: &str) -> Dialect {
        let major = |library: &str| self.major(file, library);
        match framework {
            "express" => match major("express") {
                Some(n) if n >= 5 => Dialect::Braces,
                _ => Dialect::Colon,
            },
            "koa" => match major("@koa/router").or_else(|| major("koa-router")) {
                Some(n) if n >= 14 => Dialect::Braces,
                _ => Dialect::Colon,
            },
            "restify" => match major("restify") {
                Some(n) if n < 7 => Dialect::Segments,
                _ => Dialect::Radix,
            },
            "fastify" => Dialect::Radix,
            "hono" => Dialect::Hono,
            "hapi" => Dialect::Hapi,
            "nitro" => Dialect::H3,
            _ => Dialect::Colon,
        }
    }

    /// Path patterns as templates. Mixed spellings happen where a version is
    /// not stated, so a pattern of the other kind of Express is tried too.
    pub fn forms_of(&self, framework: &str, file: &str, path: &str) -> Result<Vec<Form>, String> {
        if framework == "remix" {
            let path = super::fetch_router::plain_pattern(path);
            return paths::forms(Dialect::Braces, &path);
        }
        let dialect = self.dialect(framework, file);
        match paths::forms(dialect, path) {
            Err(why) if dialect == Dialect::Colon && path.contains("*") => Err(why),
            Err(_) if dialect == Dialect::Braces && !path.contains('(') => {
                paths::forms(Dialect::Colon, path)
            }
            other => other,
        }
    }

    /// Forget what the code of the last operation left behind.
    pub fn fresh(&self, path: &str) {
        let mut shared = self.shared.borrow_mut();
        shared.retain(|k, _| !k.starts_with("local:"));
        shared.insert("local:%path".to_owned(), Val::str(path));
        self.caught.borrow_mut().clear();
    }

    pub fn describe(&self, flat_route: &Flat) -> Vec<Op> {
        let route = &flat_route.route;
        let framework = if route.generic {
            "generic"
        } else {
            flat_route
                .chain
                .last()
                .map_or(flat_route.root.framework, |r| r.framework)
        };
        let text = |js: &Js, reason: &str, path: &str| {
            let methods = route.methods.join(",");
            js.look_at(
                &route.file,
                route.line,
                &format!("{methods} {path}"),
                reason,
            );
        };
        let path = match &flat_route.path {
            Ok(path) => path.clone(),
            Err(code) => {
                let reason = if code.starts_with('/') && code.ends_with('/') && code.len() > 1 {
                    "The path is a regular expression without an OpenAPI form."
                } else {
                    "The path is only known at run time."
                };
                text(self, reason, code);
                return Vec::new();
            }
        };
        // Only what is below the path of the mount gets there.
        let reached = flat_route.mounts.iter().all(|m| {
            let base = m.options.as_ref().and_then(|o| o.entry("%below")?.as_str());
            base.is_none_or(|b| {
                path == b || path.starts_with(&format!("{}/", b.trim_end_matches('/')))
            })
        });
        if !reached {
            return Vec::new();
        }
        // The application puts the host or a header before the path of the address.
        let front = flat_route.root.prop("%front").and_then(|f| f.as_str());
        let own = route
            .options
            .as_ref()
            .and_then(|o| o.entry("%host")?.as_str());
        let bound = own.or_else(|| {
            flat_route
                .chain
                .iter()
                .rev()
                .find_map(|r| r.prop("%host")?.as_str())
        });
        let mut host = bound.map(|h| template_of(&h));
        let (path, front) = match front {
            Some(what) => {
                let inner = path.trim_start_matches('/');
                let (first, rest) = inner.split_once('/').unwrap_or((inner, ""));
                let note = if first.starts_with([':', '*']) {
                    None
                } else if what == "host" {
                    host = Some(first.to_owned());
                    None
                } else {
                    Some(format!("Only when the header {what} is {first}."))
                };
                (format!("/{rest}"), note)
            }
            None => (path, None),
        };
        let forms = match self.forms_of(framework, &route.file, &path) {
            Ok(forms) => forms,
            Err(reason) => {
                text(self, &reason, &path);
                return Vec::new();
            }
        };
        if let Some(hook) = route.options.as_ref().and_then(|o| o.entry("%answers")) {
            let label = flat_route.root.framework;
            let base = forms.last().map(|f| f.path.clone()).unwrap_or_default();
            let out = self.answered_below(label, &hook, &flat_route.before, &base);
            if !out.is_empty() {
                return out;
            }
            // It does the same whatever the path is.
            let below = Form {
                path: format!("{}/{{path}}", base.trim_end_matches('/')),
                types: vec![("path".to_owned(), string_schema())],
                patterns: Vec::new(),
            };
            return self.direct(Direct {
                framework: "next",
                label,
                method: "ANY",
                file: route.file.clone(),
                line: route.line,
                forms: &[below],
                handler: hook,
                before: flat_route.before.clone(),
                options: None,
                notes: vec!["Answers every path below the mount.".to_owned()],
            });
        }
        let mut out = Vec::new();
        // An address without an optional part has no value for it.
        let mut every: Vec<String> = Vec::new();
        for name in forms.iter().flat_map(|f| names_of(&f.path)) {
            if !every.contains(&name) {
                every.push(name);
            }
        }
        let mut groups: Vec<(Vec<String>, Vec<Form>)> = Vec::new();
        for form in &forms {
            let own = names_of(&form.path);
            let absent: Vec<String> = every
                .iter()
                .filter(|n| !own.contains(n) && !(framework == "hapi" && beside_text(&path, n)))
                .cloned()
                .collect();
            match groups.iter_mut().find(|(without, _)| *without == absent) {
                Some((_, all)) => all.push(form.clone()),
                None => groups.push((absent, vec![form.clone()])),
            }
        }
        for method in &route.methods {
            for (absent, forms) in &groups {
                let names = Val::list(absent.iter().map(Val::str).collect());
                self.shared.borrow_mut().insert(ABSENT.to_owned(), names);
                out.extend(self.one(flat_route, framework, method, &path, forms));
            }
        }
        self.shared.borrow_mut().remove(ABSENT);
        for op in &mut out {
            op.notes.extend(front.clone());
            op.host.clone_from(&host);
        }
        out
    }

    fn one(
        &self,
        flat_route: &Flat,
        framework: &str,
        method: &str,
        path: &str,
        forms: &[Form],
    ) -> Vec<Op> {
        self.as_one(|| self.one_in(flat_route, framework, method, path, forms))
    }

    fn one_in(
        &self,
        flat_route: &Flat,
        framework: &str,
        method: &str,
        path: &str,
        forms: &[Form],
    ) -> Vec<Op> {
        let route = &flat_route.route;
        let kind = kind_of(framework);
        self.fresh(path);
        *self.method.borrow_mut() = Some(method.to_owned());
        let mut info = Info {
            framework: framework.to_owned(),
            file: route.file.clone(),
            line: route.line,
            ..Info::default()
        };
        if route.conditional {
            info.notes
                .push("Only registered under a condition that is decided at run time.".to_owned());
        }
        self.default_notes(path, &mut info);
        self.set_place(forms, kind.family);
        let inside = flat_route
            .mounts
            .iter()
            .any(|m| !matches!(m.path.as_deref(), Ok("" | "/")));
        if inside && matches!(kind.family, "express" | "koa") {
            // There req.path is only the part below the mount.
            self.shared.borrow_mut().remove("local:%paths");
        }

        let chain = flat_route.chain.iter().map(|r| Val::Router(Rc::clone(r)));
        self.shared.borrow_mut().extend([
            ("local:%file".to_owned(), Val::str(&route.file)),
            ("local:%framework".to_owned(), Val::str(framework)),
            ("local:%chain".to_owned(), Val::list(chain.collect())),
        ]);
        let typed;
        let forms = if framework == "adonis" {
            typed = self.adonis_types(flat_route, forms);
            typed.as_slice()
        } else {
            forms
        };
        let mut way = Way::default();
        for val in &flat_route.before {
            self.step_in(val, kind, false, &mut way, &mut info);
        }
        let mut handlers = route.handlers.clone();
        let mut handler = handlers.pop();
        if framework == "adonis" {
            handler = handler.map(|h| self.adonis_handler(&h, flat_route));
        }
        // What the options of the route declare.
        let mut declared = Record::default();
        if let Some(options) = &route.options {
            declared = self.recorded(|| self.read_options(framework, options, &mut info));
            if matches!(framework, "fastify" | "nitro") && !declared.bodies.is_empty() {
                // The document of the route names the media types it takes.
                self.shared
                    .borrow_mut()
                    .insert("local:%stated".to_owned(), Val::Bool(true));
            }
            for key in ["onRequest", "preParsing", "preValidation", "preHandler"] {
                if let (Some(hook), "fastify") = (options.entry(key), framework) {
                    for one in flat(&[hook]) {
                        self.pass(&one, "fastify", true, &mut way);
                    }
                }
            }
            if framework == "elysia" {
                self.elysia_guard(options, &mut way, &mut info);
            }
            if framework == "hapi" {
                for pre in options.entry("pre").map(|p| flat(&[p])).unwrap_or_default() {
                    let run = pre.entry("method").unwrap_or(pre);
                    self.pass(&run, "hapi", true, &mut way);
                }
            }
        }
        if framework == "hapi" {
            let own = route.options.as_ref().and_then(|o| o.entry("auth"));
            let auth = self.hapi_login(own, &mut way);
            way.add(auth);
        }
        if matches!(framework, "express" | "koa") {
            let below = forms.last().map_or("", |f| f.path.as_str());
            self.pass_params(&flat_route.chain, below, kind.family, &mut way);
        }
        for val in &handlers {
            self.step_in(val, kind, true, &mut way, &mut info);
        }
        if framework == "nitro" {
            // defineEventHandler({ onRequest: [needsLogin], handler })
            let object = handler
                .as_ref()
                .and_then(|h| h.as_call())
                .and_then(|(_, args, _)| args.first().cloned());
            for key in ["onRequest", "middleware"] {
                let hooks = object.as_ref().and_then(|o| o.entry(key));
                for one in hooks.map(|h| flat(&[h])).unwrap_or_default() {
                    self.step_in(&one, kind, true, &mut way, &mut info);
                }
            }
        }
        let record = self.run(handler.as_ref(), kind, declared, &mut way, &mut info, None);
        self.takes_forms(framework, route.options.as_ref(), &flat_route.chain);
        self.assemble(method, forms, record, &way, info)
    }

    /// Describe a route that no call registered, such as one given by a file.
    pub fn direct(&self, place: Direct) -> Vec<Op> {
        let router = Rc::new(Router {
            id: usize::MAX,
            framework: place.framework,
            is_app: true,
            file: place.file.clone(),
            line: place.line,
            place: 0,
            data: std::cell::RefCell::new(RouterData {
                prefix: Ok(String::new()),
                entries: Vec::new(),
                mounted: true,
                options: None,
                props: Vec::new(),
                detached: false,
            }),
        });
        let path = place
            .forms
            .last()
            .map_or_else(|| "/".to_owned(), |f| f.path.clone());
        let route = Flat {
            root: Rc::clone(&router),
            route: Rc::new(Route {
                methods: vec![place.method.to_owned()],
                path: Ok(path.clone()),
                handlers: vec![place.handler],
                options: place.options,
                file: place.file,
                line: place.line,
                conditional: false,
                generic: false,
            }),
            path: Ok(path.clone()),
            before: place.before,
            chain: vec![router],
            mounts: Vec::new(),
        };
        let mut ops = self.one(&route, place.framework, place.method, &path, place.forms);
        for op in &mut ops {
            op.framework = place.label.to_owned();
            op.notes.extend(place.notes.iter().cloned());
        }
        ops
    }

    /// The methods a handler tells apart by itself.
    pub fn compared(&self, handler: &Val, framework: &str) -> Vec<String> {
        let kind = kind_of(framework);
        self.fresh("/");
        *self.method.borrow_mut() = None;
        let mut info = Info::default();
        let args = self.exchange(kind.family);
        let record = self.recorded(|| {
            self.run_value(handler, kind, &args, &mut info, 0);
        });
        let mut out = Vec::new();
        for method in record.methods {
            if super::routers::verb(&method).is_some() && !out.contains(&method) {
                out.push(method);
            }
        }
        out
    }

    /// One piece on the way: middleware, or a guard with schemas of its own.
    fn step_in(&self, val: &Val, kind: Kind, reads: bool, way: &mut Way, info: &mut Info) {
        if val.entry("%guard").is_some() {
            self.elysia_guard(val, way, info);
            return;
        }
        if let Some(hook) = val.entry("%hook") {
            let args = val.entry("%args").map(|a| a.items()).unwrap_or_default();
            self.pass_hook(&hook, &args, kind.family, way);
            return;
        }
        if let Some((of, args, _)) = val.as_call() {
            // describeRoute of hono-openapi only documents.
            if of
                .ext_name()
                .is_some_and(|(_, n)| n.ends_with("describeRoute"))
            {
                if let Some(options) = args.first() {
                    let record = self.recorded(|| self.read_openapi(options, info));
                    way.record.absorb(record);
                }
                return;
            }
        }
        self.pass(val, kind.family, reads, way);
    }

    /// Settings with a default in the code that are part of a path.
    pub fn default_notes(&self, path: &str, info: &mut Info) {
        for (text, name) in self.defaults.borrow().iter() {
            let part = text.trim_matches('/');
            if !part.is_empty() && path.split('/').any(|s| s == part)
                || part.contains('/') && path.contains(part)
            {
                let note = format!("Part of the path comes from {name}; its default is used.");
                if !info.notes.contains(&note) {
                    info.notes.push(note);
                }
            }
        }
    }

    // ----- Following a handler -----

    /// Follow a handler and give all that is known about its operation.
    pub fn run(
        &self,
        handler: Option<&Val>,
        kind: Kind,
        declared: Record,
        way: &mut Way,
        info: &mut Info,
        args: Option<Vec<Val>>,
    ) -> Record {
        let mut start = declared;
        let mut before = std::mem::take(&mut way.record);
        let early = std::mem::take(&mut before.replies);
        before.denies = false;
        before.schemes.clear();
        // Middleware that passes every body on does not ask for one.
        before.body_seen = false;
        start.absorb(before);
        let Some(handler) = handler else {
            start.lost = true;
            start.replies = early;
            return start;
        };
        if is_static(handler) {
            info.notes.push("Serves files.".to_owned());
            start.replies = early;
            // One file tells its kind by its name.
            let one = handler.as_call().and_then(|(_, args, _)| {
                args.iter()
                    .find_map(|a| a.entry("file").and_then(|f| f.as_str()))
            });
            let mime = one.and_then(|f| super::handler::mime_of(&f));
            let schema = match mime {
                Some(mime) if mime.starts_with("text/") => string_schema(),
                _ => json!({"type": "string", "format": "binary"}),
            };
            let mime = mime.unwrap_or("application/octet-stream").to_owned();
            start.reply(Some(200), Some(mime), Some(schema));
            return start;
        }
        let args = args.unwrap_or_else(|| self.exchange(kind.family));
        let mut found = false;
        let record = self.recorded(|| {
            self.note(|r| {
                *r = start;
                r.replies.clear();
            });
            found = self.run_value(handler, kind, &args, info, 0);
        });
        if !found {
            info.notes
                .push("The handler could not be followed.".to_owned());
        }
        way.at_handler = true;
        let replies = record.replies.clone();
        let mut keep = record.clone();
        keep.replies.clear();
        way.follow(self, keep, "", true);
        let mut done = std::mem::take(&mut way.record);
        done.replies = early;
        done.replies.extend(replies);
        if kind.family == "koa" && !record.status_open {
            // Koa answers 200 once there is a body.
            for reply in &mut done.replies {
                reply.status = reply.status.or(Some(200));
            }
        }
        done.lost |= !found;
        done.methods = record.methods;
        done.mime = record.mime;
        done.body_optional = record.body_optional;
        done.open = None;
        if !found {
            done.replies.retain(|r| r.status.is_some_and(|s| s >= 400));
        }
        done
    }

    /// A handler of Hono's defineHandler: it gets the checked parts, and what it
    /// returns becomes the answer.
    fn responds(
        &self,
        handler: &Val,
        response: &Val,
        targets: Option<Val>,
        args: &[Val],
        info: &mut Info,
    ) -> bool {
        let checked = targets
            .map(|t| t.items())
            .unwrap_or_default()
            .iter()
            .filter_map(Val::as_str)
            .map(|target| {
                let key = format!("local:valid:{target}");
                let val = self.shared.borrow().get(&key).cloned();
                (target, val.unwrap_or(Val::opaque(None)))
            })
            .collect();
        let Val::Func(func) = handler else {
            return false;
        };
        if info.handler.is_empty() {
            info.handler.clone_from(&func.name);
        }
        self.doc_of(func, info);
        let mut args = args.to_vec();
        args.truncate(1);
        args.push(Val::map(checked));
        let stated = if response.is_nothing() {
            None
        } else {
            self.built_schema(response).map(|(schema, _)| schema)
        };
        let done = match self.call_func(func, args, None, None) {
            Val::OneOf(all) => all.to_vec(),
            other => vec![other],
        };
        for one in done {
            match (&one, &stated) {
                (Val::Nothing | Val::Null, None) => {
                    // Something thrown is no answer of its own.
                    if !self.shared.borrow().contains_key(super::interp::THROWN) {
                        self.note(|r| r.reply(Some(204), None, None));
                    }
                }
                (one, Some(schema)) if one.entry("%reply").is_none() => {
                    let status = self.records.borrow().last().and_then(|r| r.status);
                    let mime = Some("application/json".to_owned());
                    let schema = schema.clone();
                    self.note(|r| r.reply(Some(status.unwrap_or(200)), mime, Some(schema)));
                }
                (one, _) => {
                    let text = matches!(self.sent(one).0.as_deref(), Some("text/plain"));
                    if text && one.entry("%reply").is_none() {
                        self.note(|r| r.mime = Some("text/html".to_owned()));
                    }
                    self.reply_value(one, 200);
                }
            }
        }
        true
    }

    /// Run whatever a route was given as its handler.
    fn run_value(&self, val: &Val, kind: Kind, args: &[Val], info: &mut Info, depth: u32) -> bool {
        if depth > 6 {
            return false;
        }
        match val {
            Val::Func(func) => {
                if info.handler.is_empty() {
                    info.handler = match &func.owner {
                        Some(owner) => format!("{}.{}", owner.name, func.name),
                        None => func.name.clone(),
                    };
                }
                self.doc_of(func, info);
                let done = self.call_func(func, args.to_vec(), None, None);
                let streams = matches!(
                    func.nd.kind(),
                    "generator_function" | "generator_function_declaration"
                );
                if streams && kind.family == "elysia" {
                    self.note(|r| {
                        let status = r.status.unwrap_or(200);
                        let mime = r.mime.clone();
                        r.reply(
                            Some(status),
                            Some(mime.unwrap_or_else(|| "text/event-stream".to_owned())),
                            Some(string_schema()),
                        );
                    });
                    return true;
                }
                // A function that makes the handler.
                if let (Val::Func(inner), true) = (&done, depth < 3) {
                    return self.run_value(
                        &Val::Func(Rc::clone(inner)),
                        kind,
                        args,
                        info,
                        depth + 1,
                    );
                }
                if kind.returns {
                    self.returned(&done, kind);
                }
                true
            }
            Val::OneOf(all) => all
                .iter()
                .map(|one| self.run_value(one, kind, args, info, depth + 1))
                .fold(false, |a, b| a | b),
            Val::Map(map) => {
                if map.get("%reply").is_some() {
                    self.reply_value(val, kind.status);
                    return true;
                }
                if let Some(hook) = map.get("%hook") {
                    let own = map.get("%args").map(|a| a.items()).unwrap_or_default();
                    return self.run_value(&hook, kind, &own, info, depth + 1);
                }
                if let (Some(response), Some(inner)) = (map.get("%responds"), map.get("handler")) {
                    return self.responds(&inner, &response, map.get("%targets"), args, info);
                }
                // An object with the handler in it, such as h3's or hapi's.
                for key in ["handler", "handle", "fetch", "run"] {
                    if let Some(inner) = map.get(key) {
                        return self.run_value(&inner, kind, args, info, depth + 1);
                    }
                }
                if kind.family == "hapi" {
                    for key in ["directory", "file"] {
                        if let Some(what) = map.get(key) {
                            info.notes.push("Serves files.".to_owned());
                            let path = what.entry("path").unwrap_or(what).as_str();
                            let mime = path.as_deref().and_then(super::handler::mime_of);
                            let schema = if mime.is_some_and(|m| m.starts_with("text/")) {
                                string_schema()
                            } else {
                                json!({"type": "string", "format": "binary"})
                            };
                            let mime = mime.unwrap_or("application/octet-stream").to_owned();
                            self.note(|r| r.reply(Some(200), Some(mime), Some(schema)));
                            return true;
                        }
                    }
                    // server.decorate('handler', 'fixed', (route, options) => handler)
                    for (key, options) in val.entries() {
                        let own = self
                            .shared
                            .borrow()
                            .get(&format!("own:handler:{key}"))
                            .cloned();
                        let Some(maker) = own else { continue };
                        let route =
                            Val::map(vec![("path".to_owned(), Val::shaped(string_schema()))]);
                        let made = self.call_val(&maker, vec![route, options], None);
                        return self.run_value(&made, kind, args, info, depth + 1);
                    }
                    if map.get("view").is_some() {
                        self.note(|r| {
                            r.reply(
                                Some(200),
                                Some("text/html".to_owned()),
                                Some(string_schema()),
                            );
                        });
                        return true;
                    }
                }
                if kind.family == "elysia" {
                    self.reply_value(val, kind.status);
                    return true;
                }
                false
            }
            Val::Str(_) | Val::Num(_) | Val::Bool(_) if kind.family == "elysia" => {
                self.reply_value(val, kind.status);
                true
            }
            Val::Inst(_) | Val::Class(_) => {
                let owner = match val {
                    Val::Class(class) => self.stand_in(class),
                    other => other.clone(),
                };
                let func = ["handle", "handler", "execute"]
                    .iter()
                    .find_map(|n| self.method_of(&owner, n));
                match func {
                    Some(func) => {
                        let bound = crate::langs::script::value::bind(&func, owner);
                        self.run_value(&bound, kind, args, info, depth + 1)
                    }
                    None => false,
                }
            }
            // A list ends in the handler.
            Val::List(items) => {
                let items = items.borrow().clone();
                match items.last() {
                    Some(last) => self.run_value(last, kind, args, info, depth + 1),
                    None => false,
                }
            }
            Val::Sym(_) => {
                let Some((of, inner, _)) = val.as_call() else {
                    return false;
                };
                let passport = of
                    .origin()
                    .is_some_and(|(p, _)| matches!(p, "passport" | "koa-passport"));
                if passport {
                    // The route is where a login starts or ends.
                    let mut way = Way::default();
                    let auth = val.clone();
                    self.pass(&auth, kind.family, true, &mut way);
                    let mut own = way.record;
                    own.denies = false;
                    self.note(|r| r.absorb(own));
                    return true;
                }
                // Wrapped by a library: the function inside is the handler.
                let mut done = false;
                for one in inner.iter().rev() {
                    let is_table = matches!(one, Val::Map(m) if m.get("handler").is_some());
                    if matches!(one, Val::Func(_)) || one.as_call().is_some() || is_table {
                        done = self.run_value(one, kind, args, info, depth + 1);
                        if done {
                            break;
                        }
                    }
                }
                done
            }
            _ => false,
        }
    }

    /// Since version 2 of h3 an empty answer has the usual status.
    fn newer_h3(&self) -> bool {
        let Some(file) = self
            .shared
            .borrow()
            .get("local:%file")
            .and_then(Val::as_str)
        else {
            return false;
        };
        self.major(&file, "h3").is_some_and(|v| v >= 2) || self.major(&file, "nitro").is_some()
    }

    /// The value a handler returned.
    fn returned(&self, val: &Val, kind: Kind) {
        // Nothing is what null means to Nitro.
        if matches!(val, Val::Nothing) || kind.family == "nitro" && matches!(val, Val::Null) {
            let silent = self
                .records
                .borrow()
                .last()
                .is_some_and(|r| r.replies.is_empty() && r.status.is_some());
            let empty = matches!(kind.family, "nitro" | "adonis" | "elysia") || silent;
            let some = self
                .records
                .borrow()
                .last()
                .is_some_and(|r| r.replies.iter().any(|x| x.status.is_none_or(|s| s < 400)));
            // Something was thrown for sure, so there is no answer without one.
            let thrown = self.shared.borrow().contains_key(super::interp::THROWN);
            if empty && !some && !thrown {
                let default = if kind.family == "nitro" && !self.newer_h3() {
                    204
                } else {
                    200
                };
                self.note(|r| {
                    let status = r.status.or(Some(default));
                    r.reply(status, None, None);
                });
            }
            return;
        }
        // What cannot be known any more after a reply was sent says nothing.
        let sent = self
            .records
            .borrow()
            .last()
            .is_some_and(|r| r.replies.iter().any(|x| x.status.is_none_or(|s| s < 400)));
        if sent && (val.is_opaque() || matches!(val, Val::Sym(_))) {
            return;
        }
        self.reply_value(val, kind.status);
    }

    /// The comment above a handler.
    pub fn doc_of(&self, func: &Rc<Func>, info: &mut Info) {
        let mut at: Option<Nd> = Some(func.nd.clone());
        for _ in 0..4 {
            let Some(nd) = at else { return };
            if let Some(doc) = nd.doc() {
                take_doc(&doc, info);
                return;
            }
            at = nd.parent().filter(|p| {
                matches!(
                    p.kind(),
                    "variable_declarator"
                        | "lexical_declaration"
                        | "export_statement"
                        | "pair"
                        | "assignment_expression"
                        | "expression_statement"
                )
            });
        }
    }

    // ----- Declarations in the options of a route -----

    pub fn read_options(&self, framework: &str, options: &Val, info: &mut Info) {
        if let Some(types) = options.entry("%types") {
            self.generic_types(framework, &types.items());
        }
        match framework {
            "fastify" => {
                let Some(schema) = options.entry("schema") else {
                    return;
                };
                for (key, val) in schema.entries() {
                    match key.as_str() {
                        "body" => self.fastify_body(&schema, &val),
                        "querystring" | "query" | "params" | "headers" => {
                            let part = match key.as_str() {
                                "params" => Http::Params,
                                "headers" => Http::Headers,
                                _ => Http::Query,
                            };
                            if let Some(schema) = self.table_schema(&val) {
                                self.check_part(&part, filled_in(&schema), true);
                            }
                        }
                        "response" => self.replies_by_status(&val, info),
                        "security" => info.security = self.security(&val),
                        other => info.say(other, &val),
                    }
                }
            }
            "hono" => self.read_openapi(options, info),
            "nitro" | "express" | "koa" => {
                if let Some(doc) = options.entry("%openapi") {
                    self.read_openapi(&doc, info);
                }
            }
            "hapi" => self.hapi_options(options, info),
            "elysia" => {
                if let Some(detail) = options.entry("detail") {
                    for (key, val) in detail.entries() {
                        if key == "security" {
                            info.security = self.security(&val);
                        }
                        info.say(&key, &val);
                    }
                }
                if let Some(tags) = options.entry("tags") {
                    info.say("tags", &tags);
                }
            }
            _ => {}
        }
    }

    fn fastify_body(&self, whole: &Val, val: &Val) {
        // { content: { 'application/json': { schema } } }
        if let Some(content) = val.entry("content") {
            for (mime, entry) in content.entries() {
                if let Some(schema) = entry.entry("schema") {
                    let schema = self.json_schema(&schema, 1);
                    self.note(|r| r.body(&mime, schema));
                }
            }
            return;
        }
        let Some(schema) = self.table_schema(val).map(|s| filled_in(&s)) else {
            return;
        };
        let mimes: Vec<String> = whole
            .entry("consumes")
            .map(|c| c.items().iter().filter_map(Val::as_str).collect())
            .unwrap_or_default();
        if mimes.is_empty() {
            self.check_part(&Http::Body, schema, true);
        } else {
            for mime in mimes {
                self.note(|r| r.body(&mime, schema.clone()));
            }
        }
    }

    /// { 200: schema, '4xx': schema }
    pub fn replies_by_status(&self, table: &Val, info: &mut Info) {
        for (key, val) in table.entries() {
            let statuses: Vec<Option<i64>> = match key.parse::<i64>() {
                Ok(status) => vec![Some(status)],
                // A whole class of statuses has no single number.
                Err(_) => vec![None],
            };
            let mut mime = Some("application/json".to_owned());
            let mut schema = None;
            if let Some(content) = val.entry("content") {
                if let Some((kind, entry)) = content.entries().first() {
                    mime = Some(kind.clone());
                    schema = entry.entry("schema").and_then(|s| self.reply_schema(&s));
                }
            } else {
                let only_text = val
                    .entries()
                    .iter()
                    .all(|(k, _)| matches!(k.as_str(), "description" | "headers" | "summary"))
                    && matches!(val, Val::Map(_));
                if !only_text {
                    schema = self.reply_schema(&val);
                }
            }
            if schema == Some(json!({"nullable": true})) {
                schema = None;
            }
            if schema
                .as_ref()
                .is_some_and(|s| s.get("type") == Some(&json!("string")))
                && val.entry("content").is_none()
            {
                mime = Some("text/plain".to_owned());
            }
            for status in statuses {
                info.replies.push(Reply {
                    status,
                    mime: mime.clone().filter(|_| schema.is_some()),
                    unknown: schema.as_ref().is_some_and(is_unknown_schema),
                    schema: schema.clone(),
                });
            }
        }
    }

    fn reply_schema(&self, val: &Val) -> Option<Value> {
        // resolver(schema) of hono-openapi
        if let Some((of, args, _)) = val.as_call() {
            if of.ext_name().is_some_and(|(_, n)| n.ends_with("resolver")) {
                return self.built_schema(args.first()?).map(|(s, _)| s);
            }
        }
        if let Some(id) = val.as_str() {
            return self.shared_schema(&id);
        }
        self.table_schema(val)
    }

    /// An operation written in OpenAPI's own form, with schemas of a library.
    pub fn read_openapi(&self, def: &Val, info: &mut Info) {
        for (key, val) in def.entries() {
            match key.as_str() {
                "request" => {
                    for (part, schema) in val.entries() {
                        if part == "body" {
                            let required =
                                schema.entry("required").and_then(|r| r.as_bool()) == Some(true);
                            let content = schema.entry("content");
                            for (mime, entry) in content.map(|c| c.entries()).unwrap_or_default() {
                                if let Some((schema, _)) =
                                    entry.entry("schema").and_then(|s| self.built_schema(&s))
                                {
                                    self.note(|r| {
                                        r.body(&mime, schema);
                                        r.body_optional = !required;
                                    });
                                }
                            }
                            // The checked body is what the handler gets.
                            continue;
                        }
                        let target = match part.as_str() {
                            "params" => Http::Params,
                            "query" => Http::Query,
                            "headers" => Http::Headers,
                            "cookies" => Http::Cookies,
                            _ => continue,
                        };
                        for one in schema.items() {
                            if let Some((schema, required)) = self.built_schema(&one) {
                                self.check_part(&target, schema, required);
                            }
                        }
                    }
                }
                "parameters" => {
                    for param in val.items() {
                        let name = param.entry("name").and_then(|n| n.as_str());
                        let place = param.entry("in").and_then(|n| n.as_str());
                        let slot = match place.as_deref() {
                            Some("path") => Slot::Path,
                            Some("query") => Slot::Query,
                            Some("header") => Slot::Header,
                            Some("cookie") => Slot::Cookie,
                            _ => continue,
                        };
                        let Some(name) = name else { continue };
                        let schema = param
                            .entry("schema")
                            .and_then(|s| self.reply_schema(&s))
                            .unwrap_or_else(string_schema);
                        let required =
                            param.entry("required").and_then(|r| r.as_bool()) == Some(true);
                        self.note(|r| r.read(slot, &name, schema, required));
                    }
                }
                "requestBody" => {
                    let required = val.entry("required").and_then(|r| r.as_bool()) == Some(true);
                    let content = val
                        .entry("content")
                        .map(|c| c.entries())
                        .unwrap_or_default();
                    for (mime, entry) in content {
                        if let Some(schema) =
                            entry.entry("schema").and_then(|s| self.reply_schema(&s))
                        {
                            self.note(|r| {
                                r.body(&mime, schema);
                                r.body_optional = !required;
                            });
                        }
                    }
                }
                "responses" => self.replies_by_status(&val, info),
                "security" => info.security = self.security(&val),
                other => info.say(other, &val),
            }
        }
    }

    fn hapi_options(&self, options: &Val, info: &mut Info) {
        for (key, val) in options.entries() {
            match key.as_str() {
                "validate" => {
                    for (part, schema) in val.entries() {
                        let target = match part.as_str() {
                            "payload" => Http::Body,
                            "query" => Http::Query,
                            "params" => Http::Params,
                            "headers" => Http::Headers,
                            "state" => Http::Cookies,
                            _ => continue,
                        };
                        let multipart = options
                            .entry("payload")
                            .and_then(|p| p.entry("multipart"))
                            .is_some_and(|m| m.truthy() != Some(false));
                        let found = match &schema {
                            Val::Map(_) => self.table_schema(&schema).map(|s| (s, true)),
                            other => self.built_schema(other),
                        };
                        if let Some((schema, required)) = found {
                            if multipart && target == Http::Body {
                                self.note(|r| r.body("multipart/form-data", schema));
                            } else {
                                self.check_part(&target, schema, required);
                            }
                        }
                    }
                }
                "response" => {
                    if let Some(schema) = val.entry("schema") {
                        let table = Val::map(vec![("200".to_owned(), schema)]);
                        self.replies_by_status(&table, info);
                    }
                    if let Some(table) = val.entry("status") {
                        self.replies_by_status(&table, info);
                    }
                }
                "description" => info.summary = val.as_str(),
                "notes" => {
                    let lines: Vec<String> = val.items().iter().filter_map(Val::as_str).collect();
                    if !lines.is_empty() {
                        info.description = Some(lines.join("\n"));
                    }
                }
                "id" => info.operation_id = val.as_str(),
                "tags" => {
                    let tags = val
                        .items()
                        .into_iter()
                        .filter(|t| t.as_str().is_some_and(|t| t != "api"))
                        .collect();
                    info.say("tags", &Val::list(tags));
                }
                _ => {}
            }
        }
    }

    /// Types given to the registering call.
    fn generic_types(&self, framework: &str, types: &[Val]) {
        let ty = |i: usize| {
            types
                .get(i)
                .and_then(|t| t.as_sym().and_then(|s| s.ty.clone()))
        };
        match framework {
            "fastify" | "hapi" => {
                if let Some(first) = ty(0) {
                    let parts = self.type_fields(&first);
                    self.declare_named(&parts);
                }
            }
            "express" => {
                for (i, part) in [(0, Http::Params), (2, Http::Body), (3, Http::Query)] {
                    if let Some(ty) = ty(i) {
                        self.declare_part(&Val::http(part), &ty);
                    }
                }
                if let Some(ty) = ty(1) {
                    let schema = self.type_schema(&ty);
                    if !is_unknown_schema(&schema) {
                        self.note(|r| r.expected = Some(schema));
                    }
                }
            }
            _ => {}
        }
    }

    /// Schemas and checks an Elysia hook or guard holds.
    fn elysia_guard(&self, hook: &Val, way: &mut Way, info: &mut Info) {
        self.deeper((), || self.elysia_guard_in(hook, way, info))
    }

    fn elysia_guard_in(&self, hook: &Val, way: &mut Way, info: &mut Info) {
        let record = self.recorded(|| {
            for (key, val) in hook.entries() {
                let part = match key.as_str() {
                    "body" => Http::Body,
                    "query" => Http::Query,
                    "params" => Http::Params,
                    "headers" => Http::Headers,
                    "cookie" => Http::Cookies,
                    "response" => {
                        // One schema, or one per status.
                        let by_status = val.entries().iter().any(|(k, _)| k.parse::<i64>().is_ok());
                        if by_status {
                            self.replies_by_status(&val, info);
                        } else {
                            let table = Val::map(vec![("200".to_owned(), val.clone())]);
                            self.replies_by_status(&table, info);
                        }
                        continue;
                    }
                    "detail" => {
                        for (key, val) in val.entries() {
                            info.say(&key, &val);
                        }
                        continue;
                    }
                    _ => continue,
                };
                let found = match &val {
                    Val::Str(id) => self.shared_schema(id).map(|s| (s, true)),
                    other => self.built_schema(other),
                };
                let Some((schema, required)) = found else {
                    continue;
                };
                let schema = filled_in(&schema);
                let has_file = self
                    .settled(&schema)
                    .to_string()
                    .contains("\"format\":\"binary\"");
                if part == Http::Body && has_file {
                    self.note(|r| r.body("multipart/form-data", schema));
                } else {
                    self.check_part(&part, schema, required);
                }
            }
        });
        way.record.absorb(record);
        // What a macro of the application stands for.
        for (key, val) in hook.entries() {
            let made = self.shared.borrow().get(&format!("macro:{key}")).cloned();
            let made = match made {
                Some(run @ Val::Func(_)) => self.call_val(&run, vec![val.clone()], None),
                Some(_) if val.as_bool() == Some(false) => continue,
                Some(other) => other,
                None => continue,
            };
            if hook.address() != made.address() && matches!(made, Val::Map(_)) {
                self.elysia_guard(&made, way, info);
            }
        }
        for key in ["transform", "resolve", "beforeHandle"] {
            for run in hook.entry(key).map(|r| flat(&[r])).unwrap_or_default() {
                if hook.entry("%adds").is_some() || key == "resolve" {
                    self.pass_adding(&run, way);
                } else {
                    self.pass(&run, "elysia", true, way);
                }
            }
        }
    }

    /// derive and resolve add what they return to the context.
    fn pass_adding(&self, run: &Val, way: &mut Way) {
        let Val::Func(func) = run else { return };
        let mut added = Val::Nothing;
        let record = self.recorded(|| {
            added = self.call_func(func, self.exchange("elysia"), None, None);
            for one in match &added {
                Val::OneOf(all) => all.to_vec(),
                other => vec![other.clone()],
            } {
                if self.error_status(&one).is_some() {
                    self.thrown(&one);
                }
                for (key, val) in one.entries() {
                    self.set_local(&key, val);
                }
            }
        });
        way.follow(self, record, &func.name, true);
    }

    // ----- Logins that are stated -----

    /// Remember the security schemes an API document in the code defines.
    pub fn learn_security(&self, doc: &Val) {
        let tables = [
            doc.entry("components")
                .and_then(|c| c.entry("securitySchemes")),
            doc.entry("securityDefinitions"),
        ];
        for table in tables.into_iter().flatten() {
            for (name, def) in table.entries() {
                self.shared
                    .borrow_mut()
                    .insert(format!("security:{name}"), def);
            }
        }
    }

    /// [{ bearerAuth: [] }, { apiKey: [] }]
    pub fn security(&self, val: &Val) -> Option<Auth> {
        let mut all = Vec::new();
        for set in val.items() {
            let mut login = Auth::None;
            for (name, _) in set.entries() {
                let scheme = self.scheme_named(&name);
                login = both(
                    login,
                    match scheme {
                        Some(scheme) => any(&[scheme], false),
                        None => Auth::Unknown,
                    },
                );
            }
            all.push(login);
        }
        Some(alternatives(all))
    }

    pub fn scheme_named(&self, name: &str) -> Option<Scheme> {
        let known = self
            .shared
            .borrow()
            .get(&format!("security:{name}"))
            .cloned();
        if let Some(def) = known {
            let text = |key: &str| def.entry(key).and_then(|v| v.as_str());
            return match (text("type").as_deref(), text("scheme"), text("in")) {
                (Some("http"), Some(scheme), _) if scheme.eq_ignore_ascii_case("basic") => {
                    Some(Scheme::Basic)
                }
                (Some("http" | "oauth2" | "openIdConnect"), _, _) => Some(Scheme::Bearer),
                (Some("basic"), _, _) => Some(Scheme::Basic),
                (Some("apiKey"), _, Some(place)) => {
                    let key = text("name")?;
                    if place == "header" && key.eq_ignore_ascii_case("authorization") {
                        return Some(Scheme::Bearer);
                    }
                    Some(match place.as_str() {
                        "cookie" => Scheme::Cookie(key),
                        "query" => Scheme::Query(key),
                        _ => Scheme::Header(key),
                    })
                }
                _ => None,
            };
        }
        let low = name.to_ascii_lowercase();
        if low.contains("bearer") || low.contains("jwt") {
            Some(Scheme::Bearer)
        } else if low.contains("basic") {
            Some(Scheme::Basic)
        } else {
            None
        }
    }

    fn hapi_login(&self, own: Option<Val>, way: &mut Way) -> Auth {
        let setting = match own {
            Some(Val::Nothing) | None => self.shared.borrow().get("hapi:default").cloned(),
            other => other,
        };
        let Some(setting) = setting else {
            return Auth::None;
        };
        if matches!(setting, Val::Bool(false)) {
            return Auth::None;
        }
        let default = || {
            let shared = self.shared.borrow();
            let val = shared.get("hapi:default")?;
            val.entry("strategy").or_else(|| Some(val.clone()))
        };
        let names = match &setting {
            Val::Str(_) => setting.items(),
            _ => setting
                .entry("strategies")
                .or_else(|| setting.entry("strategy"))
                .or_else(default)
                .map(|s| s.items())
                .unwrap_or_default(),
        };
        let mode = setting.entry("mode").and_then(|m| m.as_str());
        let mut all = Vec::new();
        for name in names.iter().filter_map(Val::as_str) {
            all.push(self.hapi_strategy(&name, way));
        }
        if all.is_empty() {
            return Auth::Unknown;
        }
        let login = alternatives(all);
        match (mode.as_deref(), login) {
            (Some("try" | "optional"), Auth::Schemes { any_of, .. }) => Auth::Schemes {
                any_of,
                optional: true,
            },
            (_, login) => {
                way.record.reply(Some(401), None, Some(unknown_schema()));
                login
            }
        }
    }

    fn hapi_strategy(&self, name: &str, way: &mut Way) -> Auth {
        let known = self
            .shared
            .borrow()
            .get(&format!("hapi:strategy:{name}"))
            .cloned();
        let Some(strategy) = known else {
            return Auth::Unknown;
        };
        let scheme = strategy
            .entry("scheme")
            .and_then(|s| s.as_str())
            .unwrap_or_default();
        let options = strategy.entry("options").unwrap_or(Val::Nothing);
        let custom = self
            .shared
            .borrow()
            .get(&format!("hapi:scheme:{scheme}"))
            .cloned();
        if let Some(make) = custom {
            let made = self.call_val(&make, vec![Val::opaque(None), options], None);
            let Some(Val::Func(check)) = made.entry("authenticate") else {
                return Auth::Unknown;
            };
            let mut record = self.recorded(|| {
                self.call_func(&check, self.exchange("hapi"), None, None);
            });
            record.denies = true;
            let mut own = Way::default();
            own.follow(self, record, "authenticate", true);
            way.record.absorb(own.record);
            return own.auth.unwrap_or(Auth::Unknown);
        }
        match scheme.as_str() {
            "basic" => any(&[Scheme::Basic], false),
            "cookie" => {
                let name = options
                    .entry("cookie")
                    .and_then(|c| c.as_str().or_else(|| c.entry("name")?.as_str()))
                    .unwrap_or_else(|| "sid".to_owned());
                any(&[Scheme::Cookie(name)], false)
            }
            "jwt" | "bearer-access-token" | "bearer" => {
                let mut schemes = vec![Scheme::Bearer];
                if let Some(cookie) = options.entry("cookieKey").and_then(|c| c.as_str()) {
                    schemes.push(Scheme::Cookie(cookie));
                }
                any(&schemes, false)
            }
            _ => Auth::Unknown,
        }
    }

    // ----- Putting an operation together -----

    pub fn assemble(
        &self,
        method: &str,
        forms: &[Form],
        record: Record,
        way: &Way,
        info: Info,
    ) -> Vec<Op> {
        let mut auth = way.finish();
        if let Some(stated) = &info.security {
            // The documentation fills in what the code did not show.
            if matches!(auth, Auth::None | Auth::Unknown) && !matches!(stated, Auth::Unknown) {
                auth = stated.clone();
            }
        }
        let mut replies = info.replies.clone();
        for stated in &mut replies {
            // Only described: what the code sends tells the body.
            let refused = stated.status.is_some_and(|s| s >= 400);
            if !refused || stated.schema.is_some() || stated.mime.is_some() || stated.unknown {
                continue;
            }
            let seen = |r: &&Reply| r.status == stated.status && r.schema.is_some();
            if let Some(seen) = record.replies.iter().find(seen) {
                *stated = seen.clone();
            }
        }
        for reply in &record.replies {
            let stated = info.replies.iter().any(|r| {
                r.status == reply.status
                    // A default reply covers what else goes wrong.
                    || r.status.is_none() && reply.status.is_none_or(|s| s >= 400)
            });
            if !stated {
                replies.push(reply.clone());
            }
        }
        // The answers without a body need none declared.
        let replies = merge_replies(replies);
        let multipart = self.shared.borrow().contains_key("local:%multipart");
        let raw = self
            .shared
            .borrow()
            .get("local:%body")
            .and_then(Val::as_str);
        let mut record = record;
        let named = record
            .reads
            .iter()
            .any(|r| matches!(r.slot, Slot::Body | Slot::Form));
        if record.body_seen && !named && record.bodies.is_empty() && !record.form_whole {
            record.body_whole = true;
        }
        let request = self.body_of(method, &record, multipart, raw);
        let mut out = Vec::new();
        for form in forms {
            let mut params: Vec<Param> = Vec::new();
            for param in record.params() {
                let in_path = form.path.contains(&format!("{{{}}}", param.name));
                let common = param.place == Place::Header
                    && COMMON_HEADERS.contains(&param.name.to_ascii_lowercase().as_str());
                if param.place == Place::Path && !in_path || common {
                    continue;
                }
                params.push(param);
            }
            for (name, schema) in &form.types {
                match params
                    .iter_mut()
                    .find(|p| p.place == Place::Path && p.name == *name)
                {
                    Some(known) => {
                        if known.schema == string_schema() || is_unknown_schema(&known.schema) {
                            known.schema = schema.clone();
                        }
                    }
                    None => params.push(Param {
                        place: Place::Path,
                        name: name.clone(),
                        schema: schema.clone(),
                        required: true,
                        description: None,
                    }),
                }
            }
            for name in names_of(&form.path) {
                if !params
                    .iter()
                    .any(|p| p.place == Place::Path && p.name == name)
                {
                    params.push(Param {
                        place: Place::Path,
                        name,
                        schema: string_schema(),
                        required: true,
                        description: None,
                    });
                }
            }
            params.sort_by_key(|p| p.place);
            let mut notes = info.notes.clone();
            for remark in &record.remarks {
                if !notes.contains(remark) {
                    notes.push(remark.clone());
                }
            }
            out.push(Op {
                method: method.to_owned(),
                path: op_path(&form.path),
                host: None,
                patterns: form.patterns.iter().cloned().collect(),
                file: info.file.clone(),
                line: info.line,
                framework: info.framework.clone(),
                handler: info.handler.clone(),
                operation_id: info.operation_id.clone(),
                tags: info.tags.clone(),
                summary: info.summary.clone(),
                description: info.description.clone(),
                deprecated: info.deprecated,
                params,
                request: request.clone(),
                replies: replies.clone(),
                auth: auth.clone(),
                notes,
            });
        }
        out
    }

    /// Remember which kinds of forms the framework reads by itself.
    fn takes_forms(&self, framework: &str, options: Option<&Val>, chain: &[Rc<Router>]) {
        const FORM: &str = "application/x-www-form-urlencoded";
        const PARTS: &str = "multipart/form-data";
        let formbody = chain.iter().any(|r| r.prop("%forms").is_some());
        let mimes: &[&str] = match framework {
            "elysia" | "adonis" => &[FORM, PARTS],
            "hapi" => {
                let payload = options.and_then(|o| o.entry("payload"));
                let raw = payload
                    .as_ref()
                    .and_then(|p| p.entry("parse"))
                    .is_some_and(|p| p.as_bool() == Some(false));
                let allow = payload.and_then(|p| p.entry("allow"));
                let allowed = allow.is_none_or(|a| {
                    a.items()
                        .iter()
                        .any(|m| m.as_str().as_deref() == Some(FORM))
                });
                if raw || !allowed {
                    return;
                }
                &[FORM]
            }
            "fastify" if formbody => &[FORM],
            _ => return,
        };
        self.also_forms(mimes);
    }

    /// The body may come in these forms as well.
    pub fn also_forms(&self, mimes: &[&str]) {
        self.shared.borrow_mut().insert(
            "local:%forms".to_owned(),
            Val::list(mimes.iter().map(Val::str).collect()),
        );
    }

    /// The body of an operation. Forms always have fields, even when their names
    /// are not known, and what comes with an upload is in the same form.
    fn body_of(
        &self,
        method: &str,
        record: &Record,
        multipart: bool,
        raw: Option<String>,
    ) -> Request {
        let (mut bodies, required) = match self.body_parts(method, record, multipart, raw) {
            Request::Bodies { bodies, required } => (bodies, required),
            other => return other,
        };
        let open = json!({"type": "object", "additionalProperties": true});
        for body in &mut bodies {
            let form = matches!(
                body.mime.as_str(),
                "multipart/form-data" | "application/x-www-form-urlencoded"
            );
            if form && is_unknown_schema(&body.schema) {
                body.schema = open.clone();
            }
        }
        let at = |mime: &str| bodies.iter().position(|b| b.mime == mime);
        if let (2, Some(parts), Some(plain)) = (
            bodies.len(),
            at("multipart/form-data"),
            at("application/x-www-form-urlencoded"),
        ) {
            let more = bodies[plain].schema.get("properties").cloned();
            if let (Some(Value::Object(more)), Some(own)) =
                (more, bodies[parts].schema.as_object_mut())
            {
                let props = own.entry("properties").or_insert_with(|| json!({}));
                if let Some(props) = props.as_object_mut() {
                    for (name, field) in more {
                        props.entry(name).or_insert(field);
                    }
                }
            }
            bodies.remove(plain);
        }
        Request::Bodies { bodies, required }
    }

    fn body_parts(
        &self,
        method: &str,
        record: &Record,
        multipart: bool,
        raw: Option<String>,
    ) -> Request {
        let bodyless = matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE");
        let request = record.request();
        if bodyless {
            // A body on these is only taken when the code declares one.
            return match request {
                Request::Bodies { ref bodies, .. }
                    if bodies.iter().any(|b| !is_unknown_schema(&b.schema))
                        && !record.bodies.is_empty() =>
                {
                    request
                }
                _ => Request::None,
            };
        }
        if let (Some(mime), true) = (&raw, record.body_whole && record.bodies.is_empty()) {
            let schema = if mime.starts_with("text/") {
                string_schema()
            } else {
                json!({"type": "string", "format": "binary"})
            };
            return Request::Bodies {
                bodies: vec![Body {
                    mime: mime.clone(),
                    schema,
                }],
                required: true,
            };
        }
        // Used as a whole: it is JSON or a form of which the fields are not known.
        let whole = record.body_whole || record.form_whole;
        let request = match request {
            Request::Unknown if whole && !record.body_raw => {
                let mime = if record.body_whole {
                    "application/json"
                } else {
                    "application/x-www-form-urlencoded"
                };
                Request::Bodies {
                    bodies: vec![Body {
                        mime: mime.to_owned(),
                        schema: unknown_schema(),
                    }],
                    required: !record.body_optional,
                }
            }
            other => other,
        };
        let Request::Bodies {
            mut bodies,
            required,
        } = request
        else {
            return request;
        };
        if !multipart {
            // Body parsers take the same fields in other forms too.
            let stated = self.shared.borrow().contains_key("local:%stated");
            let also = self.shared.borrow().get("local:%forms").cloned();
            let also = also.filter(|_| !stated);
            let json = bodies
                .iter()
                .find(|b| b.mime == "application/json")
                .map(|b| b.schema.clone());
            if let (Some(schema), true) = (json, bodies.len() == 1) {
                for mime in also.map(|a| a.items()).unwrap_or_default() {
                    if let Some(mime) = mime.as_str() {
                        bodies.push(Body {
                            mime,
                            schema: form_schema(&schema),
                        });
                    }
                }
            }
            return Request::Bodies { bodies, required };
        }
        // With an upload the other fields travel in the same form.
        let mut parts: Vec<Value> = Vec::new();
        for body in &bodies {
            let whole = self.settled(&body.schema);
            if whole.get("properties").is_some() {
                parts.push(whole);
            }
        }
        if parts.is_empty() {
            return Request::Bodies {
                bodies: vec![Body {
                    mime: "multipart/form-data".to_owned(),
                    schema: bodies
                        .first()
                        .map_or_else(unknown_schema, |b| b.schema.clone()),
                }],
                required,
            };
        }
        let mut props = Vec::new();
        let mut needed = Vec::new();
        for part in parts {
            for (name, schema) in part["properties"].as_object().into_iter().flatten() {
                if !props.iter().any(|(n, _): &(String, Value)| n == name) {
                    // Whatever is not a file is text there.
                    let schema = if is_unknown_schema(schema) {
                        string_schema()
                    } else {
                        schema.clone()
                    };
                    props.push((name.clone(), schema));
                }
            }
            for name in part["required"].as_array().into_iter().flatten() {
                if let Some(name) = name.as_str() {
                    needed.push(name.to_owned());
                }
            }
        }
        Request::Bodies {
            bodies: vec![Body {
                mime: "multipart/form-data".to_owned(),
                schema: crate::model::object_schema(props, needed),
            }],
            required,
        }
    }

    /// Every operation of an application.
    pub fn routes_of(&self, root: &Rc<Router>) -> Vec<Op> {
        let rules = rules_of(root.framework);
        let (flats, cut) = crate::langs::script::graph::flatten_cut(root, &rules);
        for router in cut {
            self.look_at(
                &router.file,
                router.line,
                router.framework,
                crate::langs::script::INSIDE_ITSELF,
            );
        }
        self.by_version(&flats)
    }
}

/// Fastify and Elysia put defaults in before they check what is required.
fn filled_in(schema: &Value) -> Value {
    let mut out = schema.clone();
    if let Some(props) = out.get_mut("properties").and_then(Value::as_object_mut) {
        for field in props.values_mut() {
            *field = filled_in(field);
        }
    }
    let given: Vec<String> = out["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, field)| field.get("default").is_some())
        .map(|(name, _)| name.clone())
        .collect();
    if let Some(names) = out.get_mut("required").and_then(Value::as_array_mut) {
        names.retain(|n| !given.iter().any(|g| n.as_str() == Some(g)));
        if names.is_empty() {
            if let Some(map) = out.as_object_mut() {
                map.shift_remove("required");
            }
        }
    }
    if let Some(items) = out.get_mut("items") {
        *items = filled_in(items);
    }
    out
}

/// The same fields sent as a form, where everything not known better is text.
fn form_schema(schema: &Value) -> Value {
    let mut out = schema.clone();
    if let Some(props) = out.get_mut("properties").and_then(Value::as_object_mut) {
        for field in props.values_mut().filter(|f| is_unknown_schema(f)) {
            *field = string_schema();
        }
    }
    out
}

/// Summary, description and marks from a documentation comment.
fn take_doc(doc: &str, info: &mut Info) {
    // Comments in the form of swagger-jsdoc are YAML, not prose.
    if doc.contains("@swagger") || doc.contains("@openapi") {
        return;
    }
    let mut lines = Vec::new();
    for line in doc.lines() {
        let line = line.trim();
        if line.starts_with('@') {
            if line.starts_with("@deprecated") {
                info.deprecated = true;
            }
            break;
        }
        lines.push(line);
    }
    let text = lines.join("\n").trim().to_owned();
    if text.is_empty() {
        return;
    }
    let (first, rest) = match text.split_once('\n') {
        Some((first, rest)) => (first.trim().to_owned(), rest.trim().to_owned()),
        None => (text, String::new()),
    };
    if info.summary.is_none() && first.chars().count() <= 160 {
        info.summary = Some(first);
        if info.description.is_none() && !rest.is_empty() {
            info.description = Some(rest);
        }
    } else if info.description.is_none() {
        info.description = Some(first);
    }
}
