//! Applications and routers of the frameworks that register routes with calls.

use std::rc::Rc;

use super::interp::Js;
use super::schema::family_of;
use super::served::{served, Served};
use crate::ast::Nd;
use crate::langs::script::graph::{Entry, Mount, PathText, Route, Router, RouterData, Use};
use crate::langs::script::value::{Func, Http, SymKind, Ty, Val, MOST_ITEMS};

/// Methods Express and the routers built like it have.
const VERBS: &[&str] = &[
    "get",
    "post",
    "put",
    "patch",
    "delete",
    "del",
    "head",
    "options",
    "opts",
    "all",
    "any",
    "trace",
    "query",
    "search",
    "copy",
    "move",
    "propfind",
    "proppatch",
    "mkcol",
    "mkcalendar",
    "lock",
    "unlock",
    "purge",
    "link",
    "unlink",
    "report",
    "notify",
    "subscribe",
    "unsubscribe",
    "connect",
    "m-search",
    "merge",
    "checkout",
    "mkactivity",
    "source",
    "bind",
    "rebind",
    "unbind",
    "acl",
];

/// Libraries whose get and post call a server instead of being one.
const CLIENTS: &[&str] = &[
    "axios",
    "supertest",
    "nock",
    "msw",
    "got",
    "ky",
    "superagent",
    "chai-http",
    "request",
    "needle",
    "undici",
    "node-fetch",
    "jquery",
    "cypress",
    "@playwright/test",
    "playwright",
    "axios-mock-adapter",
    "fetch-mock",
    "@nestjs/axios",
    "@nestjs/testing",
    "wretch",
    "miragejs",
    "pretender",
    "openapi-fetch",
    "ofetch",
    "@angular/common/http",
];

pub(super) fn verb(name: &str) -> Option<String> {
    let low = name.to_ascii_lowercase();
    if !VERBS.contains(&low.as_str()) {
        return None;
    }
    Some(match low.as_str() {
        "del" => "DELETE".to_owned(),
        "opts" => "OPTIONS".to_owned(),
        "all" | "any" => "ANY".to_owned(),
        other => other.to_ascii_uppercase(),
    })
}

/// A method name as code writes it; a star is every method.
pub(super) fn method_name(text: &str) -> String {
    match text.trim().to_ascii_uppercase().as_str() {
        "*" | "ALL" | "ANY" => "ANY".to_owned(),
        "DEL" => "DELETE".to_owned(),
        other => other.to_owned(),
    }
}

/// The application that was last asked for an answer while the program loads.
const ANSWERED_BY: &str = "answered by";

impl Js {
    pub fn new_router(
        &self,
        framework: &'static str,
        is_app: bool,
        options: Option<Val>,
        at: Option<&Nd>,
    ) -> Rc<Router> {
        let prefix = match options.as_ref().and_then(|o| {
            o.entry("prefix")
                .or_else(|| o.entry("base"))
                .or_else(|| o.entry("routerPath"))
        }) {
            Some(val) if !val.is_nothing() => self.path_text(&val),
            _ => Ok(String::new()),
        };
        let router = Rc::new(Router {
            id: self.routers.borrow().len(),
            framework,
            is_app,
            file: at.map(|n| n.f.rel.clone()).unwrap_or_default(),
            line: at.map_or(0, Nd::line),
            place: at.map_or(0, |n| n.i),
            data: std::cell::RefCell::new(RouterData {
                prefix,
                entries: Vec::new(),
                mounted: false,
                options,
                props: Vec::new(),
                detached: false,
            }),
        });
        self.routers.borrow_mut().push(Rc::clone(&router));
        self.follow_longer();
        router
    }

    /// A path, or the code of one that is only known at run time.
    pub fn path_text(&self, val: &Val) -> PathText {
        match val {
            Val::Regex(text) if self.flags_of(text).is_empty() => {
                super::paths::plain_regex(text).ok_or_else(|| format!("/{text}/"))
            }
            Val::Regex(text) => Err(format!("/{text}/")),
            other => match other.as_str() {
                Some(text) => Ok(text),
                None => Err(super::eval::written(other)),
            },
        }
    }

    fn paths(&self, val: &Val) -> Vec<PathText> {
        match val {
            Val::List(items) => {
                let items = items.borrow().clone();
                items.iter().map(|v| self.path_text(v)).collect()
            }
            other => vec![self.path_text(other)],
        }
    }

    /// Where a call is written: at the name of the method, since a chain of
    /// calls starts somewhere else.
    pub fn place_of(at: Option<&Nd>) -> (String, u32) {
        let Some(nd) = at else {
            return (String::new(), 0);
        };
        let line = nd
            .field("function")
            .and_then(|f| f.field("property"))
            .map_or_else(|| nd.line(), |p| p.line());
        (nd.f.rel.clone(), line)
    }

    pub fn registered(&self, at: Option<&Nd>) {
        self.count.set(self.count.get() + 1);
        if let Some(nd) = at {
            self.mark_reached(nd.id());
        }
    }

    pub fn add_route(
        &self,
        router: &Rc<Router>,
        methods: Vec<String>,
        paths: Vec<PathText>,
        handlers: Vec<Val>,
        options: Option<Val>,
        at: Option<&Nd>,
    ) {
        self.add_route_at(router, methods, paths, handlers, options, at, None);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_route_at(
        &self,
        router: &Rc<Router>,
        methods: Vec<String>,
        paths: Vec<PathText>,
        handlers: Vec<Val>,
        options: Option<Val>,
        at: Option<&Nd>,
        place: Option<(String, u32)>,
    ) {
        self.registered(at);
        if methods == ["ANY"] {
            if let ([Ok(path)], [handler]) = (paths.as_slice(), handlers.as_slice()) {
                if self.hand_over(router, path, handler, at) {
                    return;
                }
            }
        }
        let (file, line) = place.unwrap_or_else(|| Self::place_of(at));
        let options = self.with_generics(options, at);
        for path in paths {
            router.push(Entry::Route(Rc::new(Route {
                methods: methods.clone(),
                path,
                handlers: handlers.clone(),
                options: options.clone(),
                file: file.clone(),
                line,
                conditional: self.unsure.get() > 0,
                generic: router.framework == "generic",
            })));
        }
    }

    /// Types given to the call itself: app.get<{ Params: P }>(...).
    fn with_generics(&self, options: Option<Val>, at: Option<&Nd>) -> Option<Val> {
        let args = at.and_then(|n| n.field("type_arguments"));
        let (Some(args), Some(nd)) = (args, at) else {
            return options;
        };
        let Some(module) = self.module(&nd.f.rel) else {
            return options;
        };
        let types = args
            .kids()
            .iter()
            .map(|t| {
                Val::typed(
                    Ty::Written {
                        nd: t.clone(),
                        module: module.id,
                        binds: Rc::new(Vec::new()),
                    },
                    Some(t),
                )
            })
            .collect();
        let mut items = options.as_ref().map(Val::entries).unwrap_or_default();
        items.push(("%types".to_owned(), Val::list(types)));
        Some(Val::map(items))
    }

    pub fn mount(
        &self,
        parent: &Rc<Router>,
        path: PathText,
        child: Rc<Router>,
        handlers: Vec<Val>,
        options: Option<Val>,
        at: Option<&Nd>,
    ) {
        self.registered(at);
        child.data.borrow_mut().mounted = true;
        let limit = (parent.framework == "hono").then(|| child.len());
        parent.push(Entry::Mount(Rc::new(Mount {
            path,
            child,
            handlers,
            options,
            limit,
        })));
    }

    fn add_use(&self, router: &Rc<Router>, path: Option<PathText>, handlers: Vec<Val>) {
        if handlers.is_empty() {
            return;
        }
        router.push(Entry::Use(Rc::new(Use { path, handlers })));
    }

    /// The router behind a value: itself, an instance built on one, a module
    /// that exports one, or routes() of one.
    pub fn as_router(&self, val: &Val) -> Option<Rc<Router>> {
        match val {
            Val::Router(router) => Some(Rc::clone(router)),
            Val::Inst(_) => val.entry("%router")?.as_router(),
            Val::Map(map) => {
                let inner = map
                    .get("default")
                    .or_else(|| map.get("router"))
                    .or_else(|| map.get("%router"))?;
                match inner {
                    Val::Router(router) => Some(router),
                    _ => None,
                }
            }
            Val::Module(id) => match self.export_of(*id, "default")? {
                Val::Router(router) => Some(router),
                _ => None,
            },
            Val::Sym(_) => {
                // router.handler, router.fetch
                let (of, name) = val.as_member()?;
                if name == "bind" {
                    return self.as_router(of);
                }
                matches!(name, "handler" | "fetch" | "handle" | "routes")
                    .then(|| self.as_router(of))
                    .flatten()
            }
            _ => None,
        }
    }

    /// The application behind a function that takes a request: app.fetch itself,
    /// or a function that hands the request to it.
    fn served_by(&self, val: &Val, at: Option<&Nd>) -> Option<Rc<Router>> {
        self.as_router(val).or_else(|| {
            let run = matches!(val, Val::Func(_)).then_some(val)?;
            self.shared.borrow_mut().remove(ANSWERED_BY);
            self.call_val(run, vec![Val::opaque(at)], at);
            let found = self.shared.borrow_mut().remove(ANSWERED_BY);
            found.and_then(|f| self.as_router(&f))
        })
    }

    /// Plugins and modules of Nuxt and Nitro run with what they are made for,
    /// so the calls in them are not looked at on their own.
    fn run_later(&self, name: &str, at: Option<&Nd>) {
        let Some(nd) = at.filter(|_| matches!(name, "defineNitroPlugin" | "defineNuxtModule"))
        else {
            return;
        };
        let ours = ["nuxt", "nuxt-nightly", "nitropack", "nitro"]
            .iter()
            .any(|n| self.project.depends_on(&nd.f.rel, n));
        if ours {
            let mut reached = self.reached.borrow_mut();
            reached.extend(nd.all("call_expression").iter().map(Nd::id));
        }
    }

    /// A handler for everything below a path that gives the request to another
    /// application is a mount: with the path as it is, or without its start
    /// when the handler takes that away.
    fn hand_over(&self, router: &Rc<Router>, path: &str, handler: &Val, at: Option<&Nd>) -> bool {
        let Some(base) = path.strip_suffix('*').map(|p| p.trim_end_matches('/')) else {
            return false;
        };
        let Val::Func(func) = handler else {
            return false;
        };
        let Some(body) = func.nd.field("body") else {
            return false;
        };
        let mut calls = body.all("call_expression");
        if body.is("call_expression") {
            calls.push(body.clone());
        }
        let child = calls.iter().find_map(|c| {
            let callee = super::interp::callee_of(c)?;
            let name = callee.field_text("property");
            if !callee.is("member_expression")
                || !matches!(name.as_str(), "fetch" | "handle" | "handler")
            {
                return None;
            }
            let object = callee.field("object")?;
            let found = self.name_in(object.text(), &func.scope)?;
            self.as_router(&found)
        });
        let Some(child) = child.filter(|c| c.id != router.id) else {
            return false;
        };
        let cut = calls.iter().any(|c| {
            let name = super::interp::callee_of(c).map(|f| f.field_text("property").to_owned());
            matches!(
                name.as_deref(),
                Some("replace" | "slice" | "substring" | "substr" | "split" | "replaceAll")
            )
        });
        let base = base.to_owned();
        if cut {
            self.mount(router, Ok(base), child, Vec::new(), None, at);
        } else {
            let below = Val::map(vec![("%below".to_owned(), Val::str(base))]);
            self.mount(
                router,
                Ok(String::new()),
                child,
                Vec::new(),
                Some(below),
                at,
            );
        }
        true
    }

    /// Mount a function that answers requests without a router.
    fn mount_function(&self, router: &Rc<Router>, args: &[Val], at: Option<&Nd>) -> bool {
        let Some(func @ Val::Func(_)) = args.iter().take(2).find(|a| a.is_callable()) else {
            return false;
        };
        let path = match args.first() {
            Some(first) if !first.is_callable() => self.path_text(first),
            _ => Ok(String::new()),
        };
        let options = Val::map(vec![("%answers".to_owned(), func.clone())]);
        self.add_route(
            router,
            vec!["ANY".to_owned()],
            vec![path],
            vec![func.clone()],
            Some(options),
            at,
        );
        true
    }

    // ----- Things libraries export -----

    /// Constants of libraries that stand for a status or the like.
    pub fn library_value(&self, val: &Val) -> Option<Val> {
        let (pkg, name) = val.ext_name()?;
        let last = name.rsplit('.').next().unwrap_or(&name);
        let statuses = match pkg {
            "@nestjs/common" => name.starts_with("HttpStatus."),
            "http-status-codes" | "http-status" | "http-status-codes-ts" => true,
            "axios" => name.starts_with("HttpStatusCode."),
            _ => false,
        };
        if statuses {
            return super::handler::status_word(last).map(|s| Val::Num(s as f64));
        }
        None
    }

    /// Call something that is not code of the repository.
    pub fn library_call(&self, callee: &Val, args: Vec<Val>, at: Option<&Nd>) -> Val {
        if let Some((pkg, name)) = callee.ext_name() {
            if !self.following() {
                self.server_call(pkg, &name, &args, at);
            }
            if let Some(val) = self.global_call(pkg, &name, &args, at) {
                return val;
            }
            if pkg == "%global" {
                return self.other_global(callee, &name, args, at);
            }
            if let Some(val) = self.schema_check(pkg, &name, &args) {
                return val;
            }
            if is_schema_call(pkg, &name) {
                return Val::call(callee.clone(), args, Vec::new(), at);
            }
            if let Some(val) = self.nest_config_call(pkg, &name, &args, at) {
                return val;
            }
            // Container.get(Shop) of typedi
            if let Some((of, last)) = name.rsplit_once('.') {
                let of = Val::ext(pkg, &of.split('.').collect::<Vec<_>>());
                if let Some(val) = self.container_call(&of, last, &args) {
                    return val;
                }
            }
            if let Some(val) = self.fetch_routes(pkg, &name, &args, at) {
                return val;
            }
            if let Some(val) = self.make_app(pkg, &name, &args, at) {
                return val;
            }
            if let Some(val) = self.glue_call(pkg, &name, &args, at) {
                return val;
            }
            if let Some(val) = self.openapi_call(pkg, &name, &args, at) {
                return val;
            }
            if let Some(val) = self.adonis_static(pkg, &name, &args, at) {
                return val;
            }
            if let Some(val) = hono_helper(pkg, &name, &args) {
                return val;
            }
            if let Some(val) = self.request_call(pkg, &name, &args, at) {
                return val;
            }
            let loaded = self
                .folder_call(pkg, &args, at)
                .or_else(|| self.lodash_call(pkg, &name, &args, at))
                .or_else(|| self.config_call(pkg, &name, &args, at));
            if let Some(val) = loaded {
                return val;
            }
            if let Some(val) = self.passed_through(&name, &args, at) {
                return val;
            }
            if harmless_call(pkg, &name) {
                self.run_later(&name, at);
                return Val::call(callee.clone(), args, Vec::new(), at);
            }
            self.outside(&args);
            return Val::call(callee.clone(), args, Vec::new(), at);
        }
        if let Some(rows) = self.stored_call(callee, &args, at) {
            return rows;
        }
        if let Some((of, name)) = callee.as_member() {
            if let Some(val) = self.cookie_call(of, name) {
                return val;
            }
            // server.applyMiddleware({ app, path }) of Apollo Server 2 and 3
            if let ("applyMiddleware", Some(options)) = (name, args.first()) {
                if let Some(app) = options.entry("app").and_then(|app| self.as_router(&app)) {
                    let path = options
                        .entry("path")
                        .and_then(|p| p.as_str())
                        .unwrap_or_else(|| "/graphql".to_owned());
                    let both = vec!["GET".to_owned(), "POST".to_owned()];
                    self.add_route(
                        &app,
                        both,
                        vec![Ok(path)],
                        vec![Val::call(callee.clone(), Vec::new(), Vec::new(), at)],
                        None,
                        at,
                    );
                    return Val::Nothing;
                }
            }
            if let Some(val) = self.store_call(of, name, &args) {
                return val;
            }
            // new ConfigService().get('PREFIX')
            if of
                .as_call()
                .is_some_and(|(made, _, _)| super::nest_config::is_service_class(made))
                && name.starts_with("get")
            {
                if let Some(val) = self.setting(&args, at) {
                    return val;
                }
            }
            if let Some(val) = self.container_call(of, name, &args) {
                return val;
            }
            if let Some(val) = self.loader_call(of, name, &args, at) {
                return val;
            }
            if let Some((router, words)) = router_below(callee) {
                return self.router_part(&router, &words, args, at);
            }
            if let Some(val) = self.schema_method(of, name, &args) {
                return val;
            }
            let (origin, _) = of.origin().unwrap_or(("", String::new()));
            if family_of(origin).is_some() && origin != "elysia" {
                return Val::call(callee.clone(), args, Vec::new(), at);
            }
            if let Some(val) = self.nest_app_call(of, name, &args, at) {
                return val;
            }
            match (origin, name) {
                ("hono/factory", "createApp") => {
                    return Val::Router(self.new_router("hono", true, None, at));
                }
                ("hono/factory", "createHandlers") => return Val::list(args),
                ("hono/factory", "createMiddleware" | "defineMiddleware") => {
                    return args.into_iter().next().unwrap_or(Val::Nothing);
                }
                ("hono/factory", "defineHandler") if args.first().is_some_and(Val::is_callable) => {
                    return responding(&args, None);
                }
                ("elysia", _) => {
                    return Val::call(callee.clone(), args, Vec::new(), at);
                }
                _ => {}
            }
            if matches!(
                name,
                "unless" | "single" | "fields" | "none" | "any" | "array"
            ) {
                return Val::call(callee.clone(), args, Vec::new(), at);
            }
            if origin == "express-validator" {
                return Val::call(callee.clone(), args, Vec::new(), at);
            }
        }
        // defineHandler({ json: schema })(handler)
        let made = callee.as_call().filter(|(of, _, _)| {
            let named = of.ext_name().is_some_and(|(pkg, name)| {
                pkg == "hono/handler" && name.rsplit('.').next() == Some("defineHandler")
            });
            named
                || of.as_member().is_some_and(|(maker, name)| {
                    name == "defineHandler"
                        && maker.origin().is_some_and(|(p, _)| p == "hono/factory")
                })
        });
        if let Some((_, options, _)) = made {
            return responding(&args, options.first());
        }
        // A schema that is called checks a value (arktype).
        if let Some(val) = self.schema_method(callee, "()", &args) {
            return val;
        }
        if let Some((of, name)) = callee.as_member() {
            if let Some(val) = self.passed_through(name, &args, at) {
                return val;
            }
            if of.ext_name().is_none() {
                if let Some(val) = self.sure_method(of, name, &args, at) {
                    return val;
                }
            }
        }
        self.outside(&args);
        Val::call(callee.clone(), args, Vec::new(), at)
    }

    /// Calls of a library that hand on what they are given: a reply that gets
    /// more headers, a function that runs with something around it.
    fn passed_through(&self, name: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        if !self.following() {
            return None;
        }
        let word = name.rsplit('.').next().unwrap_or(name);
        // AsyncLocalStorage.run(store, fn), tracer.startActiveSpan('name', fn)
        if matches!(word, "run" | "startActiveSpan") && args.len() > 1 {
            let run = args.last().filter(|a| matches!(a, Val::Func(_)))?;
            return Some(self.call_val(run, Vec::new(), at));
        }
        let mut replies = args.iter().filter(|a| a.entry("%reply").is_some());
        let one = replies.next().filter(|_| replies.next().is_none())?;
        Some(one.clone())
    }

    fn other_global(&self, callee: &Val, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        match name {
            "Response.json" => return self.web_reply(&args, Some("application/json")),
            "Response" => return self.web_reply(&args, None),
            "Response.redirect" => {
                self.sent_to(args.first());
                let status = args.get(1).cloned().unwrap_or(Val::Num(302.0));
                return super::handler::reply_map(None, Some(status), None);
            }
            "require" => {
                if let (Some(source), Some(nd)) = (args.first().and_then(Val::as_str), at) {
                    return self.require(&source, &nd.f.rel);
                }
            }
            "%answer" => return args.into_iter().next().unwrap_or(Val::Nothing),
            _ => {}
        }
        // Printing a value does not use it.
        if name.starts_with("console.") {
            return Val::Nothing;
        }
        self.outside(&args);
        Val::call(callee.clone(), args, Vec::new(), at)
    }

    /// Servers that are given one function for every request.
    fn server_call(&self, pkg: &str, name: &str, args: &[Val], at: Option<&Nd>) {
        let last = name.rsplit('.').next().unwrap_or(name);
        match (pkg, name) {
            ("%global" | "bun", "Bun.serve" | "serve") => {
                let Some(options) = args.first() else { return };
                self.bun_routes(options, at);
                if let Some(run) = options.entry("fetch") {
                    self.plain_server("fetch", run, at);
                }
            }
            ("%global", "Deno.serve") | ("std/http" | "@std/http", "serve") => {
                let run = args.iter().find(|a| matches!(a, Val::Func(_))).cloned();
                if let Some(run) = run.or_else(|| args.first()?.entry("handler")) {
                    self.plain_server("fetch", run, at);
                }
            }
            ("http" | "https" | "http2", _)
                if matches!(last, "createServer" | "createSecureServer") =>
            {
                if let Some(run) = args.last() {
                    self.plain_server("node", run.clone(), at);
                }
            }
            _ => {}
        }
    }

    /// The function compares the path and the method by itself.
    pub(super) fn plain_server(&self, kind: &str, run: Val, at: Option<&Nd>) {
        if !matches!(run, Val::Func(_)) || self.as_router(&run).is_some() {
            return;
        }
        let router = self.new_router("generic", true, None, at);
        router.set_prop("%plain", Val::str(kind));
        self.add_use(&router, None, vec![run]);
    }

    /// Bun.serve({ routes: { '/ships/:id': handler, '/ships': { GET, POST } } })
    pub(super) fn bun_routes(&self, options: &Val, at: Option<&Nd>) {
        let table = options.entry("routes").or_else(|| options.entry("static"));
        let entries = table.map(|t| t.entries()).unwrap_or_default();
        if entries.is_empty() {
            return;
        }
        let router = self.new_router("generic", true, None, at);
        for (path, answer) in entries {
            if answer.is_callable() {
                self.add_route(
                    &router,
                    vec!["ANY".to_owned()],
                    vec![Ok(path)],
                    vec![answer],
                    None,
                    at,
                );
            } else if answer.entry("%reply").is_some() {
                self.add_route(
                    &router,
                    vec!["GET".to_owned()],
                    vec![Ok(path)],
                    vec![answer],
                    None,
                    at,
                );
            } else {
                for (method, handler) in answer.entries() {
                    if let Some(method) = verb(&method) {
                        self.add_route(
                            &router,
                            vec![method],
                            vec![Ok(path.clone())],
                            vec![handler],
                            None,
                            at,
                        );
                    }
                }
            }
        }
    }

    /// Applications and routers of the frameworks.
    fn make_app(&self, pkg: &str, name: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let last = name.rsplit('.').next().unwrap_or(name);
        let first = args.first().cloned();
        let app = |framework: &'static str, options: Option<Val>| {
            Some(Val::Router(self.new_router(framework, true, options, at)))
        };
        let part = |framework: &'static str, options: Option<Val>| {
            Some(Val::Router(self.new_router(framework, false, options, at)))
        };
        match (pkg, last) {
            ("express" | "ultimate-express", "") => app("express", None),
            ("express" | "ultimate-express", "Router") => part("express", None),
            ("express-promise-router", "") => part("express", None),
            ("express-ws" | "@awaitjs/express", "" | "addAsync") => {
                let router = first?;
                router.as_router()?;
                Some(Val::map(vec![
                    ("app".to_owned(), router.clone()),
                    ("getWss".to_owned(), Val::opaque(at)),
                    ("%router".to_owned(), router),
                ]))
            }
            ("@feathersjs/express" | "@feathersjs/koa", "" | "koa") if first.is_some() => {
                let made = app(
                    if pkg.ends_with("koa") {
                        "koa"
                    } else {
                        "express"
                    },
                    None,
                );
                if let Some(Val::Router(router)) = &made {
                    router.set_prop("%feathers", Val::Bool(true));
                }
                made
            }
            ("koa", "") => app("koa", None),
            ("@koa/router" | "koa-router" | "koa-better-router", "" | "Router") => {
                part("koa", first)
            }
            ("oak" | "@oak/oak", "Application") => app("koa", None),
            ("oak" | "@oak/oak", "Router") => part("koa", first),
            ("koa-mount", "") => {
                let inner = args.last()?.clone();
                let path = if args.len() > 1 { first? } else { Val::str("") };
                Some(Val::map(vec![
                    ("%mount".to_owned(), path),
                    ("%inner".to_owned(), inner),
                ]))
            }
            ("koa-compose", "") => Some(Val::list(first?.items())),
            // combineRouters(a, b) gives a function that gives the middleware.
            ("koa-combine-routers", "") => Some(Val::map(vec![(
                "%called".to_owned(),
                Val::list(flat(args)),
            )])),
            // route.get('/a/:id', handler) is middleware with one route.
            ("koa-route", _) => {
                let method = verb(last)?;
                let made = self.new_router("koa", false, None, at);
                let paths = self.paths(&first?);
                self.add_route(&made, vec![method], paths, flat(&args[1..]), None, at);
                Some(Val::Router(made))
            }
            ("koa-joi-router", "") => part("koa", None),
            ("fastify", "" | "fastify" | "Fastify") => {
                let made = app("fastify", None);
                if let (Some(Val::Router(router)), Some(own)) = (
                    &made,
                    first.and_then(|o| {
                        let own = o
                            .entry("routerOptions")
                            .and_then(|r| r.entry("constraints"));
                        own.or_else(|| o.entry("constraints"))
                    }),
                ) {
                    router.set_prop("%strategies", Val::list(vec![own]));
                }
                made
            }
            ("fastify-plugin", "" | "fastifyPlugin" | "fp") => {
                let plugin = first?;
                if let Val::Func(func) = &plugin {
                    crate::langs::script::value::put(
                        &mut func.props.borrow_mut(),
                        "skip-override",
                        Val::Bool(true),
                    );
                }
                Some(plugin)
            }
            ("hono" | "hono/quick" | "hono/tiny" | "@hono/zod-openapi", "Hono" | "OpenAPIHono") => {
                let made = app("hono", None);
                if let (Some(Val::Router(router)), Some(how)) =
                    (&made, first.and_then(|o| o.entry("getPath")))
                {
                    if let Some(front) = path_front(&how) {
                        router.set_prop("%front", Val::str(front));
                    }
                }
                made
            }
            // app.use(vhost('mail.example', mail))
            ("vhost" | "koa-vhost", "") => {
                let router = self.as_router(args.get(1)?)?;
                router.set_prop("%host", first?);
                Some(Val::Router(router))
            }
            ("@hapi/hapi" | "hapi", "server" | "Server") => app("hapi", None),
            ("restify", "createServer") => app("restify", None),
            ("restify-router", "Router") => part("restify", None),
            (
                "routing-controllers",
                "createExpressServer" | "createKoaServer" | "useExpressServer" | "useKoaServer",
            ) => {
                if let Some(prefix) = args.last().and_then(|o| o.entry("routePrefix")) {
                    self.shared
                        .borrow_mut()
                        .insert("prefix:routing-controllers".to_owned(), prefix);
                }
                Some(
                    first
                        .filter(|f| f.as_router().is_some())
                        .unwrap_or(Val::opaque(at)),
                )
            }
            ("inversify-express-utils", "InversifyExpressServer") => {
                if let Some(prefix) = args.iter().find_map(|o| o.entry("rootPath")) {
                    self.shared
                        .borrow_mut()
                        .insert("prefix:inversify-express-utils".to_owned(), prefix);
                }
                Some(Val::call(
                    Val::ext(pkg, &[last]),
                    args.to_vec(),
                    Vec::new(),
                    at,
                ))
            }
            ("next-connect", "" | "nc" | "createRouter" | "createEdgeRouter") => {
                // The path comes from the file; a handler stands alone.
                let router = self.new_router("express", false, None, at);
                router.set_prop("%route", Val::Bool(true));
                Some(Val::Router(router))
            }
            ("elysia", "Elysia" | "") => app("elysia", first),
            ("h3" | "h3-nightly" | "nitro/h3", "createApp" | "createRouter" | "H3") => {
                let is_app = last != "createRouter";
                Some(Val::Router(self.new_router("nitro", is_app, None, at)))
            }
            (
                "polka"
                | "itty-router"
                | "@tinyhttp/app"
                | "restana"
                | "hyper-express"
                | "find-my-way"
                | "uWebSockets.js"
                | "worktop"
                | "0http"
                | "router"
                | "light-router"
                | "tiny-request-router",
                "" | "Router" | "App" | "Server" | "AutoRouter" | "IttyRouter" | "SSLApp"
                | "createRouter",
            ) => {
                let options = first.filter(|v| matches!(v, Val::Map(_)));
                app("generic", options)
            }
            _ => None,
        }
    }

    // ----- Calls on routers -----

    pub fn router_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        // While a handler runs its application is only looked at.
        if self.following() {
            return match name {
                "inject" | "fetch" | "handle" => Val::opaque(at),
                _ => {
                    self.outside(&args);
                    Val::opaque(at)
                }
            };
        }
        // app.fetch(request) is answered by app.
        if matches!(name, "fetch" | "handle") && !args.is_empty() {
            self.shared
                .borrow_mut()
                .insert(ANSWERED_BY.to_owned(), Val::Router(Rc::clone(router)));
            return Val::Router(Rc::clone(router));
        }
        if router.prop("%feathers").is_some() {
            if let ("configure", Some(run @ Val::Func(_))) = (name, args.first()) {
                self.call_val(run, vec![Val::Router(Rc::clone(router))], at);
                return Val::Router(Rc::clone(router));
            }
            if let ("use", [path @ Val::Str(_), service, ..]) = (name, args.as_slice()) {
                if self.feathers_service(router, &self.path_text(path), service, args.get(2), at) {
                    return Val::Router(Rc::clone(router));
                }
            }
        }
        match router.framework {
            "express" | "generic" => self.express_call(router, name, args, at),
            "koa" => self.koa_call(router, name, args, at),
            "fastify" => self.fastify_call(router, name, args, at),
            "hono" => self.hono_call(router, name, args, at),
            "hapi" => self.hapi_call(router, name, args, at),
            "restify" => self.restify_call(router, name, args, at),
            "elysia" => self.elysia_call(router, name, args, at),
            "nitro" => self.h3_call(router, name, args, at),
            "remix" => self.fetch_call(router, name, args, at),
            "adonis" => self.adonis_call(router, name, args, at),
            _ => Val::opaque(at),
        }
    }

    /// server.auth.strategy(...), app.log.info(...)
    fn router_part(
        &self,
        router: &Rc<Router>,
        words: &str,
        args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        if self.following() {
            return Val::opaque(at);
        }
        // app[method].call(app, '/path', handler)
        if let Some((method, how)) = words
            .split_once('.')
            .filter(|(_, how)| matches!(*how, "call" | "apply"))
        {
            let rest: Vec<Val> = if how == "call" {
                args.into_iter().skip(1).collect()
            } else {
                args.get(1).map(|list| list.items()).unwrap_or_default()
            };
            return self.router_call(router, method, rest, at);
        }
        let name = |i: usize| args.get(i).and_then(Val::as_str);
        if router.framework == "hapi" {
            let mut shared = self.shared.borrow_mut();
            match words {
                "auth.strategy" => {
                    if let (Some(strategy), Some(scheme)) = (name(0), name(1)) {
                        let options = args.last().cloned().unwrap_or(Val::Nothing);
                        shared.insert(
                            format!("hapi:strategy:{strategy}"),
                            Val::map(vec![
                                ("scheme".to_owned(), Val::str(scheme)),
                                ("options".to_owned(), options),
                            ]),
                        );
                    }
                    return Val::Nothing;
                }
                "auth.scheme" => {
                    if let (Some(scheme), Some(make)) = (name(0), args.get(1)) {
                        shared.insert(format!("hapi:scheme:{scheme}"), make.clone());
                    }
                    return Val::Nothing;
                }
                "auth.default" => {
                    if let Some(first) = args.first() {
                        shared.insert("hapi:default".to_owned(), first.clone());
                    }
                    return Val::Nothing;
                }
                _ => {}
            }
        }
        if router.framework == "hono" && words == "openAPIRegistry.registerComponent" {
            if let (Some(name), Some(what)) = (name(1), args.get(2)) {
                self.shared
                    .borrow_mut()
                    .insert(format!("security:{name}"), what.clone());
            }
            return Val::Nothing;
        }
        // The pieces of a call such as app.route('/x').get are routers already.
        self.outside(&args);
        Val::call(Val::opaque(at), args, Vec::new(), at)
    }

    /// Whether arguments start with a path.
    fn path_first(args: &[Val]) -> bool {
        match args.first() {
            Some(Val::Str(_) | Val::Regex(_)) => true,
            Some(Val::List(items)) => {
                let items = items.borrow();
                !items.is_empty()
                    && items
                        .iter()
                        .all(|v| matches!(v, Val::Str(_) | Val::Regex(_)))
            }
            // A value that is only known at run time stands where a path does.
            Some(Val::Sym(sym)) => {
                args.len() > 1
                    && (matches!(sym.kind, SymKind::Env(_) | SymKind::Opaque(_))
                        || matches!(sym.kind, SymKind::Member { .. })
                            && args[0].origin().is_none_or(|(p, _)| p == "%global"))
            }
            _ => false,
        }
    }

    fn express_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            if router.prop("%route").is_some() {
                let handlers = flat(&args);
                if method == "ANY" && passes_on(&handlers) {
                    self.registered(at);
                    self.add_use(router, None, handlers);
                } else {
                    self.add_route(
                        router,
                        vec![method],
                        vec![Ok(String::new())],
                        handlers,
                        None,
                        at,
                    );
                }
                return me;
            }
            // app.get('setting')
            if args.len() < 2 && name == "get" {
                self.registered(at);
                return Val::opaque(at);
            }
            let paths = if Self::path_first(&args) || args.len() > 1 && !args[0].is_callable() {
                let first = args.remove(0);
                self.paths(&first)
            } else {
                vec![Ok("/".to_owned())]
            };
            let handlers = flat(&args);
            // Middleware bound to a path like a handler.
            let between = if method == "ANY" {
                passes_on(&handlers)
            } else {
                only_passes(&handlers)
            };
            if between {
                self.pass_through(router, &[method], paths, handlers, at);
                return me;
            }
            self.add_route(router, vec![method], paths, handlers, None, at);
            return me;
        }
        match name {
            "route" if args.len() == 1 || router.framework == "express" => {
                let Some(path) = args.first() else { return me };
                let mut last = me;
                for path in self.paths(path) {
                    let made = self.new_router(router.framework, false, None, at);
                    made.set_prop("%route", Val::Bool(true));
                    self.mount(router, path, Rc::clone(&made), Vec::new(), None, at);
                    last = Val::Router(made);
                }
                last
            }
            // find-my-way: on(method, path, handler)
            "on" | "add" | "addRoute" | "route" | "register" => {
                if let Some((methods, path, handlers)) = method_path_handler(&args) {
                    self.add_route(router, methods, vec![Ok(path)], handlers, None, at);
                } else {
                    self.outside(&args);
                }
                me
            }
            "use" => {
                let paths = if Self::path_first(&args) {
                    let first = args.remove(0);
                    self.paths(&first)
                } else {
                    vec![Ok(String::new())]
                };
                self.use_all(router, &paths, &flat(&args), at);
                me
            }
            "ws" => {
                self.registered(at);
                me
            }
            // next-connect
            "handler" => me,
            "param" => {
                self.registered(at);
                keep_param(router, &args);
                me
            }
            "listen" | "set" | "enable" | "disable" | "engine" | "enabled" | "disabled" => {
                self.registered(at);
                self.outside(&args[args.len().min(1)..]);
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// use() of Express and the like: middleware, routers and folders of files.
    fn use_all(&self, router: &Rc<Router>, paths: &[PathText], handlers: &[Val], at: Option<&Nd>) {
        self.registered(at);
        for path in paths {
            let mut before: Vec<Val> = Vec::new();
            for handler in handlers {
                let whole = path.as_ref().is_ok_and(|p| p.is_empty() || p == "/");
                if let Some(child) = self.as_router(handler) {
                    self.mount(router, path.clone(), child, before.clone(), None, at);
                } else if is_static(handler) {
                    // A folder at the root has no path of its own.
                    if !whole {
                        let below = path
                            .as_ref()
                            .map(|p| format!("{}/*", p.trim_end_matches(['*', '/'])));
                        let mut all = before.clone();
                        all.push(handler.clone());
                        self.add_route(
                            router,
                            vec!["GET".to_owned()],
                            vec![below.map_err(Clone::clone)],
                            all,
                            None,
                            at,
                        );
                    }
                } else if router.framework == "express" && self.on_error(handler) {
                    self.own_errors("errors", "express", router, Some(handler));
                } else if !swagger_like(handler)
                    && !self.answered_there(router, path, handler, &before, at)
                {
                    before.push(handler.clone());
                }
            }
            let mounted = handlers.iter().any(|h| self.as_router(h).is_some());
            if !mounted {
                let own = match path {
                    Ok(p) if p.is_empty() || p == "/" => None,
                    other => Some(other.clone()),
                };
                self.add_use(router, own, before);
            }
        }
    }

    /// app.use('/ships', new ShipService(), { methods }) of Feathers: the
    /// methods of a service are routes.
    fn feathers_service(
        &self,
        router: &Rc<Router>,
        path: &PathText,
        service: &Val,
        options: Option<&Val>,
        at: Option<&Nd>,
    ) -> bool {
        const METHODS: &[(&str, &str, bool)] = &[
            ("find", "GET", false),
            ("get", "GET", true),
            ("create", "POST", false),
            ("update", "PUT", true),
            ("patch", "PATCH", true),
            ("remove", "DELETE", true),
        ];
        if router.prop("%feathers").is_none()
            || !matches!(service, Val::Inst(_) | Val::Map(_) | Val::Sym(_))
        {
            return false;
        }
        let listed = options.and_then(|o| o.entry("methods")).map(|m| m.items());
        let listed = listed.map(|l| l.iter().filter_map(Val::as_str).collect::<Vec<_>>());
        let own: Vec<_> = METHODS
            .iter()
            .filter(|(name, _, _)| match (&listed, service) {
                (Some(list), _) => list.iter().any(|l| l == name),
                (None, Val::Sym(_)) => false,
                (None, _) => self.get(service, name, None).is_callable(),
            })
            .collect();
        for (_, method, with_id) in &own {
            let full = path.clone().map(|p| {
                format!(
                    "/{}{}",
                    p.trim_matches('/'),
                    if *with_id { "/:id" } else { "" }
                )
            });
            self.add_route(
                router,
                vec![(*method).to_owned()],
                vec![full],
                vec![Val::opaque(at)],
                None,
                at,
            );
        }
        !own.is_empty()
    }

    /// A library that answers by itself was put in with use().
    fn answered_there(
        &self,
        router: &Rc<Router>,
        path: &PathText,
        handler: &Val,
        before: &[Val],
        at: Option<&Nd>,
    ) -> bool {
        let below = path.as_deref().unwrap_or("").trim_end_matches('/');
        match served(handler, below.is_empty()) {
            Some(Served::Routes(methods, own)) => {
                let methods = methods.iter().map(|m| (*m).to_owned()).collect();
                let mut all = before.to_vec();
                all.push(handler.clone());
                self.add_route(
                    router,
                    methods,
                    vec![Ok(format!("{below}{own}"))],
                    all,
                    None,
                    at,
                );
                true
            }
            Some(Served::Below(text)) => {
                if let Some(nd) = at {
                    self.look(nd, text);
                }
                false
            }
            None => false,
        }
    }

    fn koa_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            // router.get('name', '/path', handler)
            let named = args.len() > 2
                && matches!(args[0], Val::Str(_))
                && matches!(args[1], Val::Str(_) | Val::Regex(_) | Val::List(_))
                && Self::path_first(&args[1..]);
            if named {
                args.remove(0);
            }
            if args.is_empty() {
                return me;
            }
            let paths = if Self::path_first(&args) || !args[0].is_callable() {
                let first = args.remove(0);
                self.paths(&first)
            } else {
                vec![Ok("/".to_owned())]
            };
            let handlers = flat(&args);
            if method == "ANY" && passes_on(&handlers) {
                self.registered(at);
                for path in paths {
                    self.add_use(router, Some(path), handlers.clone());
                }
                return me;
            }
            self.add_route(router, vec![method], paths, handlers, None, at);
            return me;
        }
        match name {
            // koa-joi-router: route({ method, path, handler })
            "route"
                if args
                    .first()
                    .is_some_and(|a| a.entry("path").is_some() || matches!(a, Val::List(_))) =>
            {
                for spec in args[0].items() {
                    let methods = spec.entry("method").map(|m| m.items()).unwrap_or_default();
                    let methods = methods
                        .iter()
                        .filter_map(Val::as_str)
                        .map(|m| method_name(&m))
                        .collect();
                    let paths = self.paths(&spec.entry("path").unwrap_or(Val::Nothing));
                    let handlers = flat(&[spec.entry("handler").unwrap_or(Val::Nothing)]);
                    self.add_route(router, methods, paths, handlers, Some(spec), at);
                }
                me
            }
            "routes" | "middleware" => me,
            "allowedMethods" => Val::Nothing,
            "prefix" => {
                if let Some(prefix) = args.first() {
                    let more = self.path_text(prefix);
                    let mut data = router.data.borrow_mut();
                    // Routes that are there get it in front of what they have;
                    // for later ones it takes the place of the old one.
                    data.prefix = match (more, &data.prefix) {
                        (more, _) if data.entries.is_empty() => more,
                        (Ok(a), Ok(b)) => Ok(format!("{a}{b}")),
                        (Err(a), _) => Err(a),
                        (_, Err(b)) => Err(b.clone()),
                    };
                }
                me
            }
            "register" => {
                if let (Some(path), Some(methods)) = (args.first(), args.get(1)) {
                    let methods = methods
                        .items()
                        .iter()
                        .filter_map(Val::as_str)
                        .map(|m| method_name(&m))
                        .collect();
                    let handlers = flat(&args[2..]);
                    self.add_route(router, methods, self.paths(path), handlers, None, at);
                }
                me
            }
            "redirect" => {
                if let Some(path) = args.first() {
                    let status = args.get(2).cloned().unwrap_or(Val::Num(301.0));
                    let reply = super::handler::redirect_map(status);
                    self.add_route(
                        router,
                        vec!["ANY".to_owned()],
                        self.paths(path),
                        vec![reply],
                        None,
                        at,
                    );
                }
                me
            }
            "use" => {
                let paths = if Self::path_first(&args) {
                    let first = args.remove(0);
                    self.paths(&first)
                } else {
                    vec![Ok(String::new())]
                };
                let mut handlers = Vec::new();
                for handler in flat(&args) {
                    // koa-mount puts an application or middleware below a path.
                    if let Some(path) = handler.entry("%mount") {
                        let inner = handler.entry("%inner").unwrap_or(Val::Nothing);
                        self.use_all(router, &[self.path_text(&path)], &flat(&[inner]), at);
                    } else if !handler.is_nothing() {
                        handlers.push(handler);
                    }
                }
                if !handlers.is_empty() {
                    self.use_all(router, &paths, &handlers, at);
                }
                self.registered(at);
                me
            }
            "param" => {
                self.registered(at);
                keep_param(router, &args);
                me
            }
            "listen" | "on" => {
                self.registered(at);
                self.outside(&args[args.len().min(1)..]);
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    // ----- Fastify -----

    fn fastify_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            if args.is_empty() {
                return me;
            }
            let path = args.remove(0);
            let mut options = None;
            if let Some(Val::Map(_)) = args.first() {
                options = Some(args.remove(0));
            }
            let mut handlers = flat(&args);
            if handlers.is_empty() {
                if let Some(handler) = options.as_ref().and_then(|o| o.entry("handler")) {
                    handlers.push(handler);
                }
            }
            self.add_route(
                router,
                vec![method],
                self.paths(&path),
                handlers,
                options,
                at,
            );
            return me;
        }
        match name {
            "route" => {
                let Some(options) = args.first().cloned() else {
                    return me;
                };
                let path = options
                    .entry("url")
                    .or_else(|| options.entry("path"))
                    .unwrap_or_else(|| Val::opaque(at));
                let methods = route_methods(&options);
                if methods.is_empty() {
                    if let Some(nd) = at {
                        self.registered(at);
                        self.look(nd, "The route or its method is only known at run time.");
                    }
                    return me;
                }
                let handlers = options.entry("handler").into_iter().collect();
                let place = options.place();
                let paths = vec![self.path_text(&path)];
                self.add_route_at(router, methods, paths, handlers, Some(options), at, place);
                me
            }
            "register" => {
                self.fastify_register(router, &args, at);
                me
            }
            "addHook" => {
                self.registered(at);
                let hook = args.first().and_then(Val::as_str).unwrap_or_default();
                if matches!(
                    hook.as_str(),
                    "onRequest" | "preParsing" | "preValidation" | "preHandler"
                ) {
                    self.add_use(router, None, flat(&args[1..]));
                }
                me
            }
            "decorate" => {
                if let (Some(key), Some(val)) = (args.first().and_then(Val::as_str), args.get(1)) {
                    router.set_prop(&key, val.clone());
                }
                me
            }
            "addSchema" => {
                if let Some(schema) = args.first() {
                    let id = schema.entry("$id").or_else(|| {
                        // Typebox keeps the id in its options.
                        let (_, args, _) = schema.as_call()?;
                        args.last()?.entry("$id")
                    });
                    if let Some(id) = id.and_then(|i| i.as_str()) {
                        self.shared
                            .borrow_mut()
                            .insert(format!("schema:{id}"), schema.clone());
                    }
                }
                me
            }
            "use" => {
                let paths = if Self::path_first(&args) {
                    let first = args.remove(0);
                    self.paths(&first)
                } else {
                    vec![Ok(String::new())]
                };
                self.use_all(router, &paths, &flat(&args), at);
                me
            }
            "auth" => Val::call(Val::ext("@fastify/auth", &["auth"]), args, Vec::new(), at),
            "after" | "ready" | "listen" => {
                self.registered(at);
                self.outside(&args);
                me
            }
            "setErrorHandler" => {
                self.own_errors("errors", "fastify", router, args.first());
                me
            }
            "setNotFoundHandler" => {
                self.own_errors("missing", "fastify", router, args.last());
                me
            }
            "addConstraintStrategy" => {
                let mut own = router
                    .prop("%strategies")
                    .map(|s| s.items())
                    .unwrap_or_default();
                own.extend(args.first().cloned());
                router.set_prop("%strategies", Val::list(own));
                me
            }
            "addContentTypeParser" => {
                let kinds = args.first().map(Val::items).unwrap_or_default();
                if kinds
                    .iter()
                    .any(|k| k.as_str().as_deref() == Some("application/x-www-form-urlencoded"))
                {
                    router.set_prop("%forms", Val::Bool(true));
                }
                me
            }
            "decorateRequest" | "decorateReply" => {
                if let (Some(key), Some(val)) = (args.first().and_then(Val::as_str), args.get(1)) {
                    let side = if name == "decorateReply" {
                        "reply"
                    } else {
                        "request"
                    };
                    self.shared
                        .borrow_mut()
                        .insert(format!("own:{side}:{key}"), val.clone());
                }
                me
            }
            "withTypeProvider"
            | "setValidatorCompiler"
            | "setSerializerCompiler"
            | "setSchemaController"
            | "setReplySerializer"
            | "setSchemaErrorFormatter" => me,
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    pub(super) fn fastify_register(&self, router: &Rc<Router>, args: &[Val], at: Option<&Nd>) {
        self.registered(at);
        let Some(plugin) = args.first().cloned() else {
            return;
        };
        let options = match args.get(1) {
            Some(Val::Func(func)) => {
                self.call_func(func, vec![Val::Router(Rc::clone(router))], None, at)
            }
            Some(other) => other.clone(),
            None => Val::map(Vec::new()),
        };
        let mut plugin = plugin;
        for _ in 0..4 {
            plugin = match &plugin {
                Val::Module(id) => match self.export_of(*id, "default") {
                    Some(inner) if !matches!(inner, Val::Module(_)) => inner,
                    _ => break,
                },
                Val::Map(map) => match map.get("default") {
                    Some(inner) => inner,
                    None => break,
                },
                _ => break,
            };
        }
        if let Some((pkg, name)) = plugin.ext_name() {
            let (pkg, name) = (pkg.to_owned(), name);
            self.fastify_plugin(router, &pkg, &name, &options, at);
            return;
        }
        let same = match &plugin {
            Val::Func(func) => func
                .prop("skip-override")
                .is_some_and(|v| v.truthy() == Some(true)),
            _ => false,
        };
        if !plugin.is_callable() {
            if !plugin.is_nothing() {
                if let Some(nd) = at {
                    self.look(nd, "The plugin registered here could not be found.");
                }
            }
            return;
        }
        let instance = if same {
            Rc::clone(router)
        } else {
            let child = self.new_router("fastify", false, None, at);
            // What was added to the parent is there in the plugin too.
            let props = router.data.borrow().props.clone();
            child.data.borrow_mut().props = props;
            let path = match options.entry("prefix") {
                Some(prefix) if !prefix.is_nothing() => self.path_text(&prefix),
                _ => Ok(String::new()),
            };
            self.mount(router, path, Rc::clone(&child), Vec::new(), None, at);
            child
        };
        let done = Val::ext("%global", &["%answer"]);
        self.call_val(&plugin, vec![Val::Router(instance), options, done], at);
    }

    /// Plugins of the Fastify project that add routes or a login.
    fn fastify_plugin(
        &self,
        router: &Rc<Router>,
        pkg: &str,
        name: &str,
        options: &Val,
        at: Option<&Nd>,
    ) {
        match pkg {
            "@fastify/autoload" | "fastify-autoload" => self.autoload(router, options, at),
            "@fastify/formbody" | "fastify-formbody" => {
                router.set_prop("%forms", Val::Bool(true));
            }
            "@fastify/static" | "fastify-static" => {
                let serves = !matches!(options.entry("serve"), Some(Val::Bool(false)));
                let prefix = options.entry("prefix").and_then(|p| p.as_str());
                if let (Some(prefix), true) = (prefix, serves) {
                    if prefix != "/" && !prefix.is_empty() {
                        let path = format!("{}/*", prefix.trim_end_matches('/'));
                        let files =
                            Val::call(Val::ext("serve-static", &[]), Vec::new(), Vec::new(), at);
                        self.add_route(
                            router,
                            vec!["GET".to_owned()],
                            vec![Ok(path)],
                            vec![files],
                            None,
                            at,
                        );
                    }
                }
            }
            "@fastify/jwt" | "fastify-jwt" => {
                if let Some(cookie) = options.entry("cookie").and_then(|c| c.entry("cookieName")) {
                    self.shared
                        .borrow_mut()
                        .insert("fastify:jwt:cookie".to_owned(), cookie);
                }
            }
            "@fastify/bearer-auth" | "fastify-bearer-auth" => {
                let decorator = matches!(options.entry("addHook"), Some(Val::Bool(false)));
                let check = Val::call(
                    Val::ext("@fastify/bearer-auth", &["verify"]),
                    Vec::new(),
                    Vec::new(),
                    at,
                );
                if decorator {
                    router.set_prop("verifyBearerAuth", check);
                } else {
                    self.add_use(router, None, vec![check]);
                }
            }
            "@fastify/basic-auth" | "fastify-basic-auth" => {
                router.set_prop(
                    "basicAuth",
                    Val::call(
                        Val::ext("@fastify/basic-auth", &["verify"]),
                        Vec::new(),
                        Vec::new(),
                        at,
                    ),
                );
            }
            "@fastify/oauth2"
            | "fastify-oauth2"
            | "@fastify/under-pressure"
            | "under-pressure"
            | "fastify-metrics"
            | "mercurius" => {
                for (methods, path) in plugin_routes(pkg, options) {
                    let answer = Val::call(Val::ext(pkg, &["%route"]), Vec::new(), Vec::new(), at);
                    let methods = methods.iter().map(|m| (*m).to_owned()).collect();
                    self.add_route(router, methods, vec![Ok(path)], vec![answer], None, at);
                }
            }
            "@fastify/http-proxy" => {
                if let Some(nd) = at {
                    self.look(nd, "Requests are passed on to another server here.");
                }
            }
            "@fastify/swagger" => {
                for key in ["openapi", "swagger"] {
                    if let Some(doc) = options.entry(key) {
                        self.learn_security(&doc);
                    }
                }
            }
            p if p.starts_with('.') || p.starts_with('/') || p.starts_with('#') => {
                if let Some(nd) = at {
                    self.look(nd, &format!("The plugin {p} {name} could not be found."));
                }
            }
            _ => {}
        }
    }

    // ----- Hono -----

    /// Middleware bound to some methods of some paths.
    fn pass_through(
        &self,
        router: &Rc<Router>,
        methods: &[String],
        paths: Vec<PathText>,
        handlers: Vec<Val>,
        at: Option<&Nd>,
    ) {
        self.registered(at);
        let handlers = if methods.iter().any(|m| m == "ANY") {
            handlers
        } else {
            let names = methods.iter().map(Val::str).collect();
            vec![Val::map(vec![
                ("%only".to_owned(), Val::list(names)),
                ("%all".to_owned(), Val::list(handlers)),
            ])]
        };
        for path in paths {
            self.add_use(router, Some(path), handlers.clone());
        }
    }

    fn hono_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        let last_path = || {
            router
                .prop("%last")
                .and_then(|p| p.as_str())
                .unwrap_or_else(|| "/".to_owned())
        };
        if let Some(method) = verb(name) {
            let paths = if args.first().is_some_and(|a| !a.is_callable())
                && (Self::path_first(&args) || args.len() > 1)
            {
                let first = args.remove(0);
                if let Some(path) = first.as_str() {
                    router.set_prop("%last", Val::str(path));
                }
                self.paths(&first)
            } else {
                vec![Ok(last_path())]
            };
            let handlers = flat(&args);
            if self.hono_mounted(router, &paths, &handlers, at) {
                return me;
            }
            if method == "ANY" && passes_on(&handlers) {
                self.registered(at);
                for path in paths {
                    self.add_use(router, Some(path), handlers.clone());
                }
                return me;
            }
            self.add_route(router, vec![method], paths, handlers, None, at);
            return me;
        }
        match name {
            "on" if args.len() > 2 => {
                let methods: Vec<String> = args[0]
                    .items()
                    .iter()
                    .filter_map(Val::as_str)
                    .map(|m| method_name(&m))
                    .collect();
                let paths = self.paths(&args[1]);
                if methods.is_empty() {
                    if let Some(nd) = at {
                        self.registered(at);
                        self.look(nd, "The method is only known at run time.");
                    }
                    return me;
                }
                let handlers = flat(&args[2..]);
                if passes_on(&handlers) {
                    self.pass_through(router, &methods, paths, handlers, at);
                    return me;
                }
                self.add_route(router, methods, paths, handlers, None, at);
                me
            }
            "use" => {
                self.registered(at);
                let path = if Self::path_first(&args) {
                    let first = args.remove(0);
                    Some(self.path_text(&first))
                } else {
                    None
                };
                let handlers = flat(&args);
                let everywhere = Ok("/*".to_owned());
                let below = [path.clone().unwrap_or(everywhere)];
                if self.hono_mounted(router, &below, &handlers, at) {
                    return me;
                }
                // serveStatic below a path
                if let (Some(path), true) = (&path, handlers.iter().any(is_static)) {
                    let root = path
                        .as_ref()
                        .is_ok_and(|p| p == "*" || p == "/*" || p == "/");
                    if !root {
                        self.add_route(
                            router,
                            vec!["GET".to_owned()],
                            vec![path.clone()],
                            handlers,
                            None,
                            at,
                        );
                    }
                    return me;
                }
                if let (Some(Ok(path)), [handler]) = (&path, handlers.as_slice()) {
                    if self.hand_over(router, path, handler, at) {
                        return me;
                    }
                }
                let path = path.filter(|p| !p.as_ref().is_ok_and(|p| p == "*" || p == "/*"));
                self.add_use(router, path, handlers);
                me
            }
            "basePath" => {
                let child = self.new_router("hono", false, None, at);
                let path = args
                    .first()
                    .map_or(Ok(String::new()), |p| self.path_text(p));
                self.mount_open(router, path, &child);
                Val::Router(child)
            }
            "route" => {
                let path = args
                    .first()
                    .map_or(Ok(String::new()), |p| self.path_text(p));
                match args.get(1).and_then(|c| self.as_router(c)) {
                    Some(child) => {
                        // An app made with basePath belongs to the one it is from.
                        let child = child
                            .prop("%from")
                            .and_then(|f| f.as_router())
                            .unwrap_or(child);
                        self.mount(router, path, child, Vec::new(), None, at);
                    }
                    None => {
                        self.registered(at);
                        if let Some(nd) = at {
                            self.look(nd, "The application mounted here could not be read.");
                        }
                    }
                }
                me
            }
            "mount" => {
                let path = args
                    .first()
                    .map_or(Ok(String::new()), |p| self.path_text(p));
                let app = args.get(1).cloned().unwrap_or(Val::Nothing);
                self.hono_mount(router, path, &app, args.get(2), Vec::new(), at);
                me
            }
            "openapi" => {
                let Some(def) = args.first().cloned() else {
                    return me;
                };
                let path = def
                    .entry("path")
                    .map_or_else(|| Err("path".to_owned()), |p| self.path_text(&p))
                    .map(|p| p.replace('{', ":").replace('}', ""));
                let methods = route_methods(&def);
                let mut handlers: Vec<Val> = def
                    .entry("middleware")
                    .map(|m| flat(&[m]))
                    .unwrap_or_default();
                handlers.extend(args.get(1).cloned());
                self.add_route(router, methods, vec![path], handlers, Some(def), at);
                me
            }
            "onError" => {
                self.registered(at);
                self.own_errors("errors", "hono", router, args.first());
                me
            }
            "notFound" => {
                self.registered(at);
                self.own_errors("missing", "hono", router, args.first());
                me
            }
            "doc" | "doc31" | "fire" | "showRoutes" => {
                self.registered(at);
                me
            }
            "request" | "fetch" => Val::opaque(at),
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// app.all('/old/*', mount(other)): the helper gives everything below the path
    /// to another application.
    fn hono_mounted(
        &self,
        router: &Rc<Router>,
        paths: &[PathText],
        handlers: &[Val],
        at: Option<&Nd>,
    ) -> bool {
        let Some(place) = handlers.iter().position(|h| h.entry("%mounted").is_some()) else {
            return false;
        };
        let app = handlers[place].entry("%mounted").unwrap_or(Val::Nothing);
        let how = handlers[place].entry("%how");
        for path in paths {
            let base = path
                .clone()
                .map(|p| p.trim_end_matches('*').trim_end_matches('/').to_owned());
            self.hono_mount(
                router,
                base,
                &app,
                how.as_ref(),
                handlers[..place].to_vec(),
                at,
            );
        }
        true
    }

    fn hono_mount(
        &self,
        router: &Rc<Router>,
        path: PathText,
        app: &Val,
        how: Option<&Val>,
        before: Vec<Val>,
        at: Option<&Nd>,
    ) {
        self.registered(at);
        // The request goes on with its whole path.
        let whole = how
            .and_then(|o| o.entry("replaceRequest"))
            .is_some_and(|r| r.as_bool() == Some(false) || gives_back(&r));
        match self.served_by(app, at) {
            Some(child) => match path {
                Ok(base) if whole => {
                    let below = Val::map(vec![("%below".to_owned(), Val::str(base))]);
                    self.mount(router, Ok(String::new()), child, before, Some(below), at);
                }
                path => self.mount(router, path, child, before, None, at),
            },
            None => {
                let base = path.map_or(Val::opaque(at), Val::str);
                if !self.mount_function(router, &[base, app.clone()], at) {
                    if let Some(nd) = at {
                        self.look(nd, "The application mounted here could not be read.");
                    }
                }
            }
        }
    }

    /// Mount a router that shares the routes of its parent for good.
    fn mount_open(&self, parent: &Rc<Router>, path: PathText, child: &Rc<Router>) {
        child.set_prop("%from", Val::Router(Rc::clone(parent)));
        child.data.borrow_mut().mounted = true;
        parent.push(Entry::Mount(Rc::new(Mount {
            path,
            child: Rc::clone(child),
            handlers: Vec::new(),
            options: None,
            limit: None,
        })));
    }

    // ----- Hapi -----

    fn hapi_call(&self, router: &Rc<Router>, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        let me = Val::Router(Rc::clone(router));
        match name {
            "route" => {
                let Some(first) = args.first() else { return me };
                let routes = first.items();
                for route in &routes {
                    self.hapi_route(router, route, at);
                }
                self.registered(at);
                me
            }
            "register" => {
                self.registered(at);
                let outer = args.get(1).and_then(hapi_prefix);
                for plugin in args.first().map(Val::items).unwrap_or_default() {
                    self.hapi_register(router, &plugin, outer.as_ref(), at);
                }
                me
            }
            // server.rules((rules, info) => ({ auth: rules.staff ? 'jwt' : false }))
            "rules" => {
                self.registered(at);
                if let Some(run) = args.first() {
                    router.set_prop("%rules", run.clone());
                }
                me
            }
            // server.decorate('toolkit', 'created', function (data) { .. })
            "decorate" => {
                let side = args.first().and_then(Val::as_str).unwrap_or_default();
                let key = args.get(1).and_then(Val::as_str);
                let (Some(key), Some(val)) = (key, args.get(2)) else {
                    return me;
                };
                let side = match side.as_str() {
                    "server" => {
                        router.set_prop(&key, val.clone());
                        return me;
                    }
                    "toolkit" => "reply",
                    "request" => "request",
                    "handler" => "handler",
                    _ => return me,
                };
                self.shared
                    .borrow_mut()
                    .insert(format!("own:{side}:{key}"), val.clone());
                me
            }
            "ext" => {
                self.registered(at);
                let hook = args.first().and_then(Val::as_str).unwrap_or_default();
                if matches!(
                    hook.as_str(),
                    "onRequest" | "onPreAuth" | "onCredentials" | "onPostAuth" | "onPreHandler"
                ) {
                    self.add_use(router, None, flat(&args[1..]));
                }
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    fn hapi_route(&self, router: &Rc<Router>, route: &Val, at: Option<&Nd>) {
        if let Val::OneOf(all) = route {
            for one in all.iter() {
                self.hapi_route(router, one, at);
            }
            return;
        }
        let methods = route_methods(route);
        if methods.is_empty() {
            if let Some(nd) = at {
                self.look(nd, "The route or its method is only known at run time.");
            }
            return;
        }
        let path = route
            .entry("path")
            .map_or_else(|| Err("path".to_owned()), |p| self.path_text(&p));
        let mut options = route
            .entry("options")
            .or_else(|| route.entry("config"))
            .unwrap_or_else(|| Val::map(Vec::new()));
        if let Val::Func(func) = &options {
            options = self.call_func(func, vec![Val::Router(Rc::clone(router))], None, at);
        }
        let rules = route.entry("rules").or_else(|| options.entry("rules"));
        let info = Val::map(
            ["method", "path", "vhost"]
                .iter()
                .filter_map(|key| Some(((*key).to_owned(), route.entry(key)?)))
                .collect(),
        );
        // What the plugin makes of them, then the one that registered it; the
        // options of the route and of the inner plugin count more.
        let mut near = Some(Rc::clone(router));
        while let Some(realm) = near {
            if let Some(run) = realm.prop("%rules") {
                let given = rules.clone().unwrap_or(Val::Nothing);
                let made = self.call_val(&run, vec![given, info.clone()], at);
                options = laid_over(&made, &options);
            }
            near = realm.prop("%parent").and_then(|p| p.as_router());
        }
        let handler: Vec<Val> = route
            .entry("handler")
            .or_else(|| options.entry("handler"))
            .into_iter()
            .collect();
        let place = route.place();
        let hosts = route.entry("vhost").map(|v| v.items()).unwrap_or_default();
        let hosts: Vec<Val> = hosts.into_iter().filter(|h| h.as_str().is_some()).collect();
        if hosts.is_empty() {
            self.add_route_at(
                router,
                methods,
                vec![path],
                handler,
                Some(options),
                at,
                place,
            );
            return;
        }
        for host in hosts {
            let mut entries = options.entries();
            entries.push(("%host".to_owned(), host));
            let own = Some(Val::map(entries));
            let (methods, path, handler) = (methods.clone(), path.clone(), handler.clone());
            self.add_route_at(router, methods, vec![path], handler, own, at, place.clone());
        }
    }

    fn hapi_register(&self, router: &Rc<Router>, item: &Val, outer: Option<&Val>, at: Option<&Nd>) {
        let mut plugin = item.clone();
        if let Val::Module(id) = &plugin {
            if let Some(inner) = self
                .export_of(*id, "plugin")
                .or_else(|| self.export_of(*id, "default"))
            {
                plugin = inner;
            }
        }
        let options = item
            .entry("options")
            .unwrap_or_else(|| Val::map(Vec::new()));
        let prefix = hapi_prefix(item).or_else(|| outer.cloned());
        for _ in 0..3 {
            match plugin.entry("plugin").or_else(|| plugin.entry("default")) {
                Some(Val::Module(id)) => {
                    match self
                        .export_of(id, "plugin")
                        .or_else(|| self.export_of(id, "default"))
                    {
                        Some(inner) => plugin = inner,
                        None => {
                            plugin = Val::Module(id);
                            break;
                        }
                    }
                }
                Some(inner) => plugin = inner,
                None => break,
            }
        }
        let run = match &plugin {
            Val::Module(id) => self.export_of(*id, "register"),
            other => other.entry("register"),
        };
        let Some(run) = run else {
            let known = plugin.origin().is_some();
            if !known && !plugin.is_nothing() {
                if let Some(nd) = at {
                    self.look(nd, "The plugin registered here could not be found.");
                }
            }
            return;
        };
        let child = self.new_router("hapi", false, None, at);
        child.set_prop("%parent", Val::Router(Rc::clone(router)));
        let path = prefix.map_or(Ok(String::new()), |p| self.path_text(&p));
        self.mount(router, path, Rc::clone(&child), Vec::new(), None, at);
        self.call_val(&run, vec![Val::Router(child), options], at);
    }

    // ----- Restify -----

    fn restify_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            if args.is_empty() {
                return me;
            }
            let first = args.remove(0);
            let options = matches!(first, Val::Map(_)).then(|| first.clone());
            let path = first
                .entry("path")
                .or_else(|| first.entry("url"))
                .unwrap_or(first);
            let handlers = flat(&args);
            let choice = handlers.iter().position(|h| !conditional(h).is_empty());
            let Some(choice) = choice else {
                let name = route_name(options.as_ref(), &method, &path);
                self.add_route(
                    router,
                    vec![method],
                    self.paths(&path),
                    handlers,
                    options,
                    at,
                );
                return Val::str(name);
            };
            // Every candidate is a route of its own until they are put together.
            for candidate in conditional(&handlers[choice]) {
                let mut all = handlers[..choice].to_vec();
                all.extend(flat(
                    &candidate
                        .entry("handler")
                        .map(|h| h.items())
                        .unwrap_or_default(),
                ));
                all.extend_from_slice(&handlers[choice + 1..]);
                let mut stated = options.as_ref().map(Val::entries).unwrap_or_default();
                stated.extend(
                    candidate
                        .entries()
                        .into_iter()
                        .filter(|(k, _)| k != "handler"),
                );
                stated.push((super::versions::CANDIDATE.to_owned(), Val::Bool(true)));
                self.add_route(
                    router,
                    vec![method.clone()],
                    self.paths(&path),
                    all,
                    Some(Val::map(stated)),
                    at,
                );
            }
            return me;
        }
        match name {
            "use" | "pre" => {
                self.registered(at);
                let mut handlers = Vec::new();
                for handler in flat(&args) {
                    let choices = conditional(&handler);
                    if choices.is_empty() {
                        handlers.push(handler);
                    } else {
                        let all = choices.iter().filter_map(|c| c.entry("handler")).collect();
                        handlers.push(Val::one_of(all));
                    }
                }
                self.add_use(router, None, handlers);
                me
            }
            "rm" => {
                let name = args.first().and_then(Val::as_str);
                let mut data = router.data.borrow_mut();
                data.entries.retain(|entry| match (entry, &name) {
                    (Entry::Route(route), Some(name)) => {
                        let path = route.path.as_ref().map_or(Val::Nothing, Val::str);
                        let method = route.methods.first().cloned().unwrap_or_default();
                        let stays = route_name(route.options.as_ref(), &method, &path) != *name;
                        if !stays {
                            self.undone
                                .borrow_mut()
                                .push((route.file.clone(), route.line));
                        }
                        stays
                    }
                    _ => true,
                });
                Val::Bool(true)
            }
            // restify-router
            "applyRoutes" => {
                if let Some(server) = args.first().and_then(|s| self.as_router(s)) {
                    let path = args
                        .get(1)
                        .filter(|p| !p.is_nothing())
                        .map_or(Ok(String::new()), |p| self.path_text(p));
                    self.mount(&server, path, Rc::clone(router), Vec::new(), None, at);
                }
                me
            }
            "add" => {
                if let Some(child) = args.get(1).and_then(|c| self.as_router(c)) {
                    let path = self.path_text(&args[0]);
                    self.mount(router, path, child, Vec::new(), None, at);
                }
                me
            }
            "group" => {
                let path = args
                    .first()
                    .map_or(Ok(String::new()), |p| self.path_text(p));
                let child = self.new_router("restify", false, None, at);
                let between = if args.len() > 2 {
                    flat(&args[1..args.len() - 1])
                } else {
                    Vec::new()
                };
                self.mount(router, path, Rc::clone(&child), between, None, at);
                if let Some(run) = args.last() {
                    self.call_val(run, vec![Val::Router(child)], at);
                }
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    // ----- Elysia -----

    fn elysia_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        mut args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            if args.is_empty() {
                return me;
            }
            let path = args.remove(0);
            let options = args.get(1).cloned();
            let handler = args.first().cloned().into_iter().collect();
            self.add_route(
                router,
                vec![method],
                self.paths(&path),
                handler,
                options,
                at,
            );
            return me;
        }
        match name {
            "route" if args.len() > 2 => {
                let methods = args[0]
                    .items()
                    .iter()
                    .filter_map(Val::as_str)
                    .map(|m| method_name(&m))
                    .collect();
                let options = args.get(3).cloned();
                let paths = self.paths(&args[1]);
                self.add_route(router, methods, paths, vec![args[2].clone()], options, at);
                me
            }
            "group" => {
                let path = args
                    .first()
                    .map_or(Ok(String::new()), |p| self.path_text(p));
                let child = self.new_router("elysia", false, None, at);
                let guard = (args.len() > 2).then(|| args[1].clone());
                let before = guard.map(|g| vec![guard_of(&g)]).unwrap_or_default();
                self.mount(router, path, Rc::clone(&child), before, None, at);
                if let Some(run) = args.last() {
                    self.call_val(run, vec![Val::Router(child)], at);
                }
                me
            }
            "guard" => {
                self.registered(at);
                let hook = args.first().cloned().unwrap_or(Val::Nothing);
                match args.get(1) {
                    Some(run) => {
                        let child = self.new_router("elysia", false, None, at);
                        self.mount(
                            router,
                            Ok(String::new()),
                            Rc::clone(&child),
                            vec![guard_of(&hook)],
                            None,
                            at,
                        );
                        self.call_val(run, vec![Val::Router(child)], at);
                    }
                    None => self.add_use(router, None, vec![guard_of(&hook)]),
                }
                me
            }
            "use" => {
                self.registered(at);
                for plugin in flat(&args) {
                    let plugin = match &plugin {
                        Val::Module(id) => self.export_of(*id, "default").unwrap_or(plugin.clone()),
                        other => other.clone(),
                    };
                    if let Some(child) = self.as_router(&plugin) {
                        // Hooks that are not local also hold for the parent.
                        let shared: Vec<Val> = child
                            .data
                            .borrow()
                            .entries
                            .iter()
                            .filter_map(|e| match e {
                                Entry::Use(used) => Some(used.handlers.clone()),
                                _ => None,
                            })
                            .flatten()
                            .filter(|h| h.entry("%open").is_some())
                            .collect();
                        self.mount(router, Ok(String::new()), child, Vec::new(), None, at);
                        self.add_use(router, None, shared);
                    } else if plugin.is_callable() {
                        self.call_val(&plugin, vec![me.clone()], at);
                    } else if let Some((of, args, _)) = plugin.as_call() {
                        if of.origin().is_some_and(|(p, _)| p == "@elysiajs/static") {
                            let prefix = args.first().and_then(|a| a.entry("prefix"));
                            let prefix = match prefix {
                                Some(prefix) if !prefix.is_nothing() => self.path_text(&prefix),
                                _ => Ok("/public".to_owned()),
                            };
                            // At the root it has no path of its own.
                            if !matches!(prefix.as_deref(), Ok("" | "/")) {
                                let below =
                                    prefix.map(|p| format!("{}/*", p.trim_end_matches('/')));
                                self.add_route(
                                    router,
                                    vec!["GET".to_owned()],
                                    vec![below],
                                    vec![plugin.clone()],
                                    None,
                                    at,
                                );
                            }
                        }
                        if let Some(doc) = args.first().and_then(|a| a.entry("documentation")) {
                            self.learn_security(&doc);
                        }
                    }
                }
                me
            }
            "model" => {
                match (args.first(), args.get(1)) {
                    (Some(Val::Str(id)), Some(schema)) => {
                        self.shared
                            .borrow_mut()
                            .insert(format!("schema:{id}"), schema.clone());
                    }
                    (Some(map @ Val::Map(_)), _) => {
                        for (id, schema) in map.entries() {
                            self.shared
                                .borrow_mut()
                                .insert(format!("schema:{id}"), schema);
                        }
                    }
                    _ => {}
                }
                me
            }
            "onBeforeHandle" | "derive" | "resolve" | "onTransform" | "transform" | "onParse"
            | "onRequest" => {
                self.registered(at);
                let mut open = matches!(name, "onRequest");
                if let Some(Val::Map(map)) = args.first() {
                    open |= map
                        .get("as")
                        .and_then(|a| a.as_str())
                        .is_some_and(|a| a == "global" || a == "scoped");
                    args.remove(0);
                }
                let mut items = vec![
                    ("%guard".to_owned(), Val::Bool(true)),
                    ("beforeHandle".to_owned(), Val::list(flat(&args))),
                ];
                if matches!(name, "derive" | "resolve") {
                    items.push(("%adds".to_owned(), Val::Bool(true)));
                }
                if open {
                    items.push(("%open".to_owned(), Val::Bool(true)));
                }
                self.add_use(router, None, vec![Val::map(items)]);
                me
            }
            "as" | "propagate" => {
                // The hooks so far are given on to the parent.
                let entries = router.data.borrow().entries.clone();
                for entry in entries {
                    if let Entry::Use(used) = entry {
                        for handler in &used.handlers {
                            if let Val::Map(map) = handler {
                                map.set("%open", Val::Bool(true));
                            }
                        }
                    }
                }
                me
            }
            "mount" => {
                self.registered(at);
                let child = args.last().and_then(|c| self.served_by(c, at));
                match child {
                    Some(child) => {
                        let path = if args.len() > 1 {
                            self.path_text(&args[0])
                        } else {
                            Ok(String::new())
                        };
                        self.mount(router, path, child, Vec::new(), None, at);
                    }
                    None if self.mount_function(router, &args, at) => {}
                    None => {
                        if let Some(nd) = at {
                            self.look(nd, "The application mounted here could not be read.");
                        }
                    }
                }
                me
            }
            "ws" => {
                self.registered(at);
                me
            }
            "macro" => {
                self.registered(at);
                let table = match (args.first(), args.get(1)) {
                    (Some(Val::Str(name)), Some(def)) => vec![(name.to_string(), def.clone())],
                    (Some(map @ Val::Map(_)), _) => map.entries(),
                    _ => Vec::new(),
                };
                for (name, def) in table {
                    self.shared
                        .borrow_mut()
                        .insert(format!("macro:{name}"), def);
                }
                me
            }
            // Everything else returns the application for the next call.
            _ => {
                if matches!(name, "error" | "onError" | "listen" | "onStart") {
                    self.registered(at);
                }
                if name == "onError" {
                    self.own_errors("errors", "elysia", router, args.last());
                }
                me
            }
        }
    }

    // ----- h3 -----

    fn h3_call(&self, router: &Rc<Router>, name: &str, mut args: Vec<Val>, at: Option<&Nd>) -> Val {
        let me = Val::Router(Rc::clone(router));
        if let Some(method) = verb(name) {
            if args.len() < 2 {
                return me;
            }
            let path = args.remove(0);
            self.add_route(
                router,
                vec![method],
                self.paths(&path),
                flat(&args),
                None,
                at,
            );
            return me;
        }
        match name {
            "on" | "add" if args.len() > 2 => {
                // on(method, path, handler), and add(path, handler, method) of version 1
                let (methods, path, handler) = if name == "on" {
                    (args[0].clone(), args[1].clone(), args[2].clone())
                } else {
                    (args[2].clone(), args[0].clone(), args[1].clone())
                };
                let methods = methods
                    .items()
                    .iter()
                    .filter_map(Val::as_str)
                    .map(|m| {
                        if m.is_empty() {
                            "ANY".to_owned()
                        } else {
                            method_name(&m)
                        }
                    })
                    .collect();
                self.add_route(router, methods, self.paths(&path), vec![handler], None, at);
                me
            }
            "use" | "mount" => {
                self.registered(at);
                let path = if Self::path_first(&args) {
                    let first = args.remove(0);
                    Some(self.path_text(&first))
                } else {
                    None
                };
                for handler in flat(&args) {
                    // useBase('/api', router.handler)
                    let based = handler.as_call().and_then(|(of, args, _)| {
                        of.ext_name().filter(|(_, n)| n.ends_with("useBase"))?;
                        Some((self.path_text(args.first()?), self.as_router(args.get(1)?)?))
                    });
                    let child = match based {
                        // The base is the path the handler is used on already.
                        Some((base, child)) => Some((path.clone().unwrap_or(base), child)),
                        None => self
                            .as_router(&handler)
                            .map(|c| (path.clone().unwrap_or_else(|| Ok(String::new())), c)),
                    };
                    if let Some((base, child)) = child {
                        let base = base.map(|b| b.trim_end_matches(['*', '/']).to_owned());
                        self.mount(router, base, child, Vec::new(), None, at);
                    } else if let (Some(path), true) = (&path, name == "use") {
                        // A handler below a path answers everything there.
                        if answers(&handler) {
                            self.add_route(
                                router,
                                vec!["ANY".to_owned()],
                                vec![path.clone()],
                                vec![handler],
                                None,
                                at,
                            );
                        } else {
                            self.add_use(router, Some(path.clone()), vec![handler]);
                        }
                    } else if !matches!(handler, Val::Map(_)) {
                        self.add_use(router, None, vec![handler]);
                    }
                }
                me
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    // ----- Unknown frameworks -----

    /// A call that has the form of a route but belongs to no known framework.
    pub fn generic_call(&self, owner: &Val, name: &str, args: &[Val], nd: &Nd) {
        if owner.as_router().is_some() || owner.as_http().is_some() {
            return;
        }
        let origin = owner
            .origin()
            .map(|(p, _)| p.to_owned())
            .unwrap_or_default();
        let client = CLIENTS
            .iter()
            .any(|c| origin == *c || origin.starts_with(&format!("{c}/")));
        if client || origin.starts_with('%') {
            return;
        }
        let route = match verb(name) {
            Some(method) => match args.first() {
                Some(Val::Str(path)) if path.starts_with('/') || path.is_empty() => {
                    let rest = flat(&args[1..]);
                    rest.iter()
                        .any(|v| holds_function(v, 0))
                        .then(|| (vec![method], path.to_string(), rest))
                }
                _ => None,
            },
            None if matches!(
                name,
                "route" | "on" | "add" | "addRoute" | "register" | "handle"
            ) =>
            {
                method_path_handler(args)
            }
            _ => None,
        };
        let key = format!("generic:{}", owner.address());
        let router = |js: &Js| -> Rc<Router> {
            let known = js.shared.borrow().get(&key).and_then(Val::as_router);
            known.unwrap_or_else(|| {
                let made = js.new_router("generic", true, None, Some(nd));
                js.shared
                    .borrow_mut()
                    .insert(key.clone(), Val::Router(Rc::clone(&made)));
                // As long as it is there no other value gets its address.
                js.shared
                    .borrow_mut()
                    .insert(format!("kept:{key}"), owner.clone());
                made
            })
        };
        if let Some((methods, path, handlers)) = route {
            // Without any idea what the receiver is, its prefix is not known.
            if owner.address() == 0
                || owner.is_opaque()
                || owner.as_sym().is_some_and(|s| s.ty.is_some())
            {
                self.registered(Some(nd));
                self.look(
                    nd,
                    "The router these routes are added to could not be followed.",
                );
                return;
            }
            self.add_route(
                &router(self),
                methods,
                vec![Ok(path)],
                handlers,
                None,
                Some(nd),
            );
            return;
        }
        if matches!(name, "use" | "mount" | "route" | "group") {
            let (Some(Val::Str(path)), Some(child)) = (args.first(), args.get(1)) else {
                return;
            };
            let known = self
                .shared
                .borrow()
                .get(&format!("generic:{}", child.address()))
                .and_then(Val::as_router);
            if let Some(child) = known {
                let parent = router(self);
                self.mount(
                    &parent,
                    Ok(path.to_string()),
                    child,
                    Vec::new(),
                    None,
                    Some(nd),
                );
            }
        }
    }
}

/// The candidates of Restify's conditionalHandler; empty for anything else.
fn conditional(handler: &Val) -> Vec<Val> {
    match handler.as_call() {
        Some((of, args, _))
            if of
                .ext_name()
                .is_some_and(|(_, n)| n.ends_with("conditionalHandler")) =>
        {
            args.iter()
                .flat_map(Val::items)
                .filter(|c| c.entry("handler").is_some())
                .collect()
        }
        _ => Vec::new(),
    }
}

/// ('GET', '/path', handler) in this order.
fn method_path_handler(args: &[Val]) -> Option<(Vec<String>, String, Vec<Val>)> {
    let methods: Vec<String> = args
        .first()?
        .items()
        .iter()
        .filter_map(Val::as_str)
        .map(|m| method_name(&m))
        .collect();
    let plain = !methods.is_empty()
        && methods
            .iter()
            .all(|m| m == "ANY" || VERBS.contains(&m.to_ascii_lowercase().as_str()));
    let path = args.get(1)?.as_str()?;
    let handlers = flat(&args[2..]);
    (plain && path.starts_with('/') && handlers.iter().any(|h| holds_function(h, 0)))
        .then_some((methods, path, handlers))
}

pub(super) fn route_methods(options: &Val) -> Vec<String> {
    options
        .entry("method")
        .map(|m| m.items())
        .unwrap_or_default()
        .iter()
        .filter_map(Val::as_str)
        .map(|m| method_name(&m))
        .collect()
}

fn hapi_prefix(item: &Val) -> Option<Val> {
    item.entry("routes")?.entry("prefix")
}

/// The router a chain of members hangs on, with the names after it.
fn router_below(val: &Val) -> Option<(Rc<Router>, String)> {
    let mut names = Vec::new();
    let mut at = val.clone();
    loop {
        let next = {
            let (of, name) = at.as_member()?;
            names.push(name.to_owned());
            of.clone()
        };
        if let Val::Router(router) = next {
            names.reverse();
            return Some((router, names.join(".")));
        }
        at = next;
    }
}

/// Lists of middleware inside lists, as one list.
pub(super) fn flat(args: &[Val]) -> Vec<Val> {
    let mut out = Vec::new();
    flat_into(args, &mut Vec::new(), &mut out);
    out
}

/// A list that is inside itself ends there.
fn flat_into(args: &[Val], inside: &mut Vec<usize>, out: &mut Vec<Val>) {
    for arg in args {
        match arg {
            Val::List(items) => {
                if inside.contains(&arg.address()) || inside.len() > 60 || out.len() > MOST_ITEMS {
                    out.push(Val::opaque(None));
                    continue;
                }
                inside.push(arg.address());
                let items = items.borrow().clone();
                flat_into(&items, inside, out);
                inside.pop();
            }
            Val::Nothing | Val::Null | Val::Bool(_) => {}
            other => out.push(other.clone()),
        }
    }
}

/// Whether a value is a function or wraps one.
pub(super) fn holds_function(val: &Val, depth: u32) -> bool {
    match val {
        Val::Func(_) => true,
        Val::Class(_) => depth == 0,
        Val::Sym(_) if depth < 4 => match val.as_call() {
            Some((_, args, _)) => args.iter().any(|a| holds_function(a, depth + 1)),
            None => false,
        },
        Val::List(items) => items.borrow().iter().any(|v| holds_function(v, depth + 1)),
        _ => false,
    }
}

/// Folders of files, in the words of the libraries that serve them.
pub(super) fn is_static(val: &Val) -> bool {
    let Some((of, _, _)) = val.as_call() else {
        return false;
    };
    match of.ext_name() {
        Some((pkg, name)) => {
            let last = name.rsplit('.').next().unwrap_or(&name);
            matches!(
                pkg,
                "serve-static" | "koa-static" | "koa-send" | "sirv" | "express-static-gzip"
            ) || pkg == "express" && last == "static"
                || pkg == "@elysiajs/static"
                || last == "serveStatic"
        }
        None => false,
    }
}

/// Pages that show the documentation of an API, not part of it.
fn swagger_like(val: &Val) -> bool {
    val.origin().is_some_and(|(pkg, _)| {
        matches!(
            pkg,
            "swagger-ui-express"
                | "redoc-express"
                | "koa2-swagger-ui"
                | "@scalar/express-api-reference"
        )
    })
}

/// Whether the last of some handlers hands the request on: then these are
/// middleware, also when they are bound to every method.
pub(super) fn passes_on(handlers: &[Val]) -> bool {
    let Some(last) = handlers.last() else {
        return false;
    };
    match last {
        Val::Func(func) => {
            let Some(params) = func.nd.field("parameters") else {
                return false;
            };
            let kids = params.kids();
            let Some(next) = kids.last().filter(|_| kids.len() > 1) else {
                return false;
            };
            let name = next
                .field("pattern")
                .map_or_else(|| next.text().to_owned(), |p| p.text().to_owned());
            if kids.len() == 2 && name != "next" {
                return false;
            }
            let Some(body) = func.nd.field("body") else {
                return false;
            };
            body.all("call_expression").iter().any(|c| {
                let args = c.field("arguments").map(|a| a.kids()).unwrap_or_default();
                c.field_text("function") == name && args.is_empty()
                    || c.field_text("function") != name
                        && args.iter().any(|a| a.is("identifier") && a.text() == name)
            }) || body.is("call_expression") && body.field_text("function") == name
        }
        // Middleware of libraries: cors(), passport.authenticate(...)
        Val::Sym(_) => !holds_function(last, 0) && last.origin().is_some(),
        _ => false,
    }
}

/// Whether the last of some handlers of one method never is the end of the
/// way: it hands the request on, and gives no answer unless it refuses.
fn only_passes(handlers: &[Val]) -> bool {
    match handlers.last() {
        Some(Val::Func(func)) => hands_on(func, 0),
        Some(_) => passes_on(handlers),
        None => false,
    }
}

fn hands_on(func: &Func, depth: u32) -> bool {
    let kids = func
        .nd
        .field("parameters")
        .map(|p| p.kids())
        .unwrap_or_default();
    let name = |nd: &Nd| {
        nd.field("pattern")
            .map_or_else(|| nd.text().to_owned(), |p| p.text().to_owned())
    };
    let (Some(next), Some(body)) = (
        kids.last().filter(|_| kids.len() > 1),
        func.nd.field("body"),
    ) else {
        return false;
    };
    let (next, reply) = (name(next), name(&kids[kids.len() - 2]));
    if depth > 4 || kids.len() == 2 && next != "next" {
        return false;
    }
    let mut calls = body.all("call_expression");
    if body.is("call_expression") {
        calls.push(body.clone());
    }
    let goes = |call: &Nd| {
        let args = call
            .field("arguments")
            .map(|a| a.kids())
            .unwrap_or_default();
        let callee = call.field_text("function");
        if callee == next {
            return args.is_empty();
        }
        // The handler this one is wrapped around decides.
        args.iter().any(|a| a.is("identifier") && a.text() == next)
            && match func.scope.get(&callee) {
                Some(Val::Func(inner)) => hands_on(&inner, depth + 1),
                Some(other) => passes_on(&[other]),
                None => false,
            }
    };
    let answers = |call: &Nd| {
        let callee = call.field_text("function");
        let ends = [
            "json",
            "jsonp",
            "send",
            "end",
            "render",
            "redirect",
            "sendFile",
            "sendfile",
            "download",
            "sendStatus",
            "write",
            "pipe",
        ];
        let own = callee
            .strip_prefix(reply.as_str())
            .is_some_and(|rest| rest.starts_with(['.', '?', '\n', ' ']));
        own && callee
            .rsplit('.')
            .next()
            .is_some_and(|last| ends.contains(&last.trim()))
    };
    if !calls.iter().any(goes) {
        return false;
    }
    // if (!allowed) return res.sendStatus(403); next();
    let last_calls = match body.kids().last() {
        Some(last) if body.is("statement_block") => {
            let mut found = last.all("call_expression");
            if last.is("call_expression") {
                found.push(last.clone());
            }
            found
        }
        _ => calls.clone(),
    };
    !calls.iter().any(answers) || last_calls.iter().any(goes) && !last_calls.iter().any(answers)
}

/// Whether an h3 handler gives an answer in some case.
fn answers(val: &Val) -> bool {
    let func = match val {
        Val::Func(func) => Rc::clone(func),
        Val::Sym(_) => match val.as_call() {
            Some((_, args, _)) => match args.first() {
                Some(Val::Func(func)) => Rc::clone(func),
                Some(Val::Map(map)) => match map.get("handler") {
                    Some(Val::Func(func)) => func,
                    _ => return false,
                },
                _ => return false,
            },
            None => return false,
        },
        _ => return false,
    };
    match func.nd.field("body") {
        Some(body) if body.is("statement_block") => body
            .all("return_statement")
            .iter()
            .any(|r| !r.kids().is_empty()),
        Some(_) => true,
        None => false,
    }
}

fn guard_of(hook: &Val) -> Val {
    let mut items = hook.entries();
    items.push(("%guard".to_owned(), Val::Bool(true)));
    if hook
        .entry("as")
        .and_then(|a| a.as_str())
        .is_some_and(|a| a == "global" || a == "scoped")
    {
        items.push(("%open".to_owned(), Val::Bool(true)));
    }
    Val::map(items)
}

/// Whether a call builds a schema rather than an application or a check.
fn is_schema_call(pkg: &str, name: &str) -> bool {
    if family_of(pkg).is_none() {
        return false;
    }
    let last = name.rsplit('.').next().unwrap_or(name);
    match pkg {
        "elysia" => name.starts_with("t.") || name.starts_with("Type."),
        "@hono/zod-openapi" => name.starts_with("z."),
        "celebrate" => name.starts_with("Joi."),
        _ => !matches!(
            last,
            "Check" | "Parse" | "Decode" | "Errors" | "Cast" | "Convert"
        ),
    }
}

/// The name Restify gives a route: the one stated, or made from method and path.
fn route_name(options: Option<&Val>, method: &str, path: &Val) -> String {
    if let Some(name) = options.and_then(|o| o.entry("name")?.as_str()) {
        return name;
    }
    format!("{method}{}", path.as_str().unwrap_or_default())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .to_lowercase()
}

/// Helpers of Hono that put middleware together.
fn hono_helper(pkg: &str, name: &str, args: &[Val]) -> Option<Val> {
    let all = |rest: &[Val]| Val::list(flat(rest));
    match (pkg, name) {
        ("hono/factory", "createMiddleware") => args.first().cloned(),
        ("hono/factory" | "hono/handler", "defineMiddleware") => args.first().cloned(),
        ("hono/handler", "composeHandlers") => Some(all(args)),
        // defineHandler(before, handler): what the handler returns is the answer.
        ("hono/factory" | "hono/handler", "defineHandler") if args.first()?.is_callable() => {
            Some(responding(args, None))
        }
        ("@hono/zod-openapi", "createRoute") => args.first().cloned(),
        ("hono/mount", "mount") => Some(Val::map(vec![
            ("%mounted".to_owned(), args.first()?.clone()),
            (
                "%how".to_owned(),
                args.get(1).cloned().unwrap_or(Val::Nothing),
            ),
        ])),
        ("hono/combine", "every") => Some(all(args)),
        ("hono/combine", "some") => Some(Val::map(vec![("%some".to_owned(), all(args))])),
        ("hono/combine", "except") => Some(Val::map(vec![
            ("%except".to_owned(), args.first()?.clone()),
            ("%all".to_owned(), all(&args[1..])),
        ])),
        _ => None,
    }
}

/// The handlers of defineHandler: the ones before, the checks of the options and
/// the last one, of which every value is made an answer.
fn responding(handlers: &[Val], options: Option<&Val>) -> Val {
    let mut handlers = flat(handlers);
    let Some(last) = handlers.pop() else {
        return Val::Nothing;
    };
    let mut targets = Vec::new();
    let part = |name: &str| {
        options
            .and_then(|o| o.entry(name))
            .filter(|v| !v.is_nothing())
    };
    for target in ["param", "query", "header", "cookie", "form", "json", "body"] {
        let Some(check) = part(target) else { continue };
        targets.push(Val::str(target));
        let check = Val::call(
            Val::ext("hono/handler", &["validator"]),
            vec![Val::str(target), check],
            Vec::new(),
            None,
        );
        handlers.push(check);
    }
    handlers.push(Val::map(vec![
        (
            "%responds".to_owned(),
            part("response").unwrap_or(Val::Nothing),
        ),
        ("%targets".to_owned(), Val::list(targets)),
        ("handler".to_owned(), last),
    ]));
    Val::list(handlers)
}

/// router.param('id', fn) or router.param(['id', 'slug'], fn)
/// Settings with others laid over them.
fn laid_over(below: &Val, above: &Val) -> Val {
    let (Val::Map(_), Val::Map(_)) = (below, above) else {
        return if above.is_nothing() {
            below.clone()
        } else {
            above.clone()
        };
    };
    let mut out = below.entries();
    for (key, val) in above.entries() {
        match out.iter_mut().find(|(k, _)| *k == key) {
            Some((_, known)) => *known = laid_over(known, &val),
            None => out.push((key, val)),
        }
    }
    Val::map(out)
}

fn keep_param(router: &Rc<Router>, args: &[Val]) {
    let (Some(names), Some(hook)) = (args.first(), args.get(1)) else {
        return;
    };
    for name in names.items().iter().filter_map(Val::as_str) {
        let key = format!("param:{name}");
        let mut all = router.prop(&key).map(|l| l.items()).unwrap_or_default();
        all.push(hook.clone());
        router.set_prop(&key, Val::list(all));
    }
}

/// Whether a function gives back what it gets: (request) => request.
fn gives_back(val: &Val) -> bool {
    let Val::Func(func) = val else {
        return false;
    };
    let named = func
        .nd
        .field("parameter")
        .or_else(|| func.nd.field("parameters")?.kids().first().cloned());
    let name = named.map(|p| match p.field("pattern") {
        Some(inner) => inner.text().to_owned(),
        None => p.text().to_owned(),
    });
    let given = func.nd.field("body").map(|b| {
        let text = b
            .text()
            .trim_matches(|c: char| c == '{' || c == '}' || c.is_whitespace());
        text.trim_start_matches("return ")
            .trim_end_matches(';')
            .trim()
            .to_owned()
    });
    match (name, given) {
        (Some(name), Some(given)) => name == given,
        _ => false,
    }
}

/// What getPath of Hono puts before the path of the address, if anything: the host
/// or a header of the request.
fn path_front(how: &Val) -> Option<String> {
    let Val::Func(func) = how else {
        return None;
    };
    let text = func.nd.text();
    let mut header = None;
    for (at, _) in text.match_indices(".get(") {
        let name = text[at + 5..]
            .trim_start()
            .trim_start_matches(['\'', '"', '`']);
        let end = name.find(['\'', '"', '`']).unwrap_or(0);
        let name = &name[..end];
        if name.eq_ignore_ascii_case("host") || name.eq_ignore_ascii_case("x-forwarded-host") {
            return Some("host".to_owned());
        }
        if !name.is_empty() && text[..at].ends_with("headers") {
            header = Some(name.to_owned());
        }
    }
    if text.contains(".hostname") || text.contains(".host") {
        return Some("host".to_owned());
    }
    // An address without its scheme starts with the host.
    let scheme = "https?:\\/";
    if let Some(at) = text.find(scheme) {
        let rest = &text[at + scheme.len()..];
        let skipped = rest.split('(').next().unwrap_or("");
        let host =
            skipped.contains("[^/]") || skipped.contains("[^\\/]") || skipped.contains(".*?\\/");
        if rest.contains('(') && !host {
            return Some("host".to_owned());
        }
    }
    header
}

/// The routes plugins of Fastify add by themselves.
fn plugin_routes(pkg: &str, options: &Val) -> Vec<(Vec<&'static str>, String)> {
    let get = |path: String| vec![(vec!["GET"], path)];
    let named = |key: &str| {
        options
            .entry(key)
            .filter(|v| !v.is_nothing() && v.truthy() != Some(false))
    };
    let url = |given: &Val| {
        given
            .as_str()
            .or_else(|| given.entry("url").and_then(|u| u.as_str()))
    };
    match pkg {
        "@fastify/oauth2" | "fastify-oauth2" => named("startRedirectPath")
            .and_then(|p| p.as_str())
            .map(get)
            .unwrap_or_default(),
        "@fastify/under-pressure" | "under-pressure" => match named("exposeStatusRoute") {
            Some(given) => get(url(&given).unwrap_or_else(|| "/status".to_owned())),
            None => Vec::new(),
        },
        "fastify-metrics" => match options.entry("endpoint") {
            Some(Val::Null | Val::Bool(false)) => Vec::new(),
            Some(given) => get(url(&given).unwrap_or_else(|| "/metrics".to_owned())),
            None => get("/metrics".to_owned()),
        },
        "mercurius" if !matches!(options.entry("routes"), Some(Val::Bool(false))) => {
            let path = named("path")
                .and_then(|p| p.as_str())
                .unwrap_or_else(|| "/graphql".to_owned());
            vec![(vec!["GET", "POST"], path)]
        }
        _ => Vec::new(),
    }
}

/// Calls that take the request without using it up, or build middleware.
fn harmless_call(pkg: &str, name: &str) -> bool {
    // What these hold is run where the project is put together.
    matches!(
        name,
        "defineNitroPlugin" | "defineNuxtModule" | "definePlugin"
    ) || matches!(
        pkg,
        "express-validator"
            | "url"
            | "querystring"
            | "qs"
            | "request-ip"
            | "cors"
            | "helmet"
            | "morgan"
            | "pino-http"
            | "cookie-parser"
            | "body-parser"
            | "compression"
            | "express-session"
            | "passport"
            | "koa-passport"
            | "multer"
            | "celebrate"
            | "@hono/zod-validator"
            | "@hono/standard-validator"
            | "hono/validator"
            | "hono-openapi"
            | "hono-openapi/zod"
            | "@hono/typebox-validator"
            | "@hono/valibot-validator"
            | "@hono/arktype-validator"
            | "routing-controllers"
            | "on-finished"
            | "vary"
            | "etag"
            | "accepts"
            | "type-is"
            | "raw-body"
            | "ip"
    ) || pkg.starts_with("hono/")
        || pkg.starts_with("@nestjs/")
        || pkg == "express" && !name.is_empty()
}

/// The part of the request a name stands for in validators.
pub(super) fn part_named(name: &str) -> Option<Http> {
    Some(match name.to_ascii_lowercase().as_str() {
        "body" | "json" | "payload" => Http::Body,
        "form" | "formdata" => Http::Form,
        "query" | "querystring" => Http::Query,
        "params" | "param" => Http::Params,
        "headers" | "header" => Http::Headers,
        "cookies" | "cookie" | "signedcookies" | "state" => Http::Cookies,
        _ => return None,
    })
}
