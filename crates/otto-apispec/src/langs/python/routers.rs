//! Applications, routers and what is registered on them.

use std::cell::RefCell;
use std::rc::Rc;

use super::around::is_start;
use super::eval::written;
use super::interp::{with_decorator, Given, Py};
use super::project::Target;
use super::types::{called, last};
use crate::ast::Nd;
use crate::langs::script::graph::{
    flatten, Entry, Mount, PathText, Route, Router, RouterData, Use,
};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Func, Http, Val};

/// Methods that functions and classes are named after.
/// Marks the configuration of an application.
pub(super) const CONFIG: &str = "%config";
/// One of the routes of a router that is walked over.
pub(super) const ONE_ROUTE: &str = "%route";

pub(super) const VERBS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "trace",
];

pub(super) fn verb(name: &str) -> Option<String> {
    VERBS
        .iter()
        .find(|v| v.eq_ignore_ascii_case(name))
        .map(|v| v.to_uppercase())
}

/// Decorators that say something about a route without registering it.
const MARKS: &[&str] = &[
    "arguments",
    "response",
    "alt_response",
    "paginate",
    "etag",
    "doc",
    "expect",
    "marshal_with",
    "marshal_list_with",
    "param",
    "header",
    "produces",
    "hide",
    "deprecated",
    "input",
    "output",
    "auth_required",
    "vendor",
    "representation",
    "security",
];

/// Decorators that run a function around every handler.
const HOOKS: &[&str] = &[
    "before_request",
    "before_app_request",
    "before_websocket",
    "middleware",
    "on_request",
    "errorhandler",
    "app_errorhandler",
    "exception_handler",
    "exception",
    "error",
    "hook",
    "url_value_preprocessor",
    "app_url_value_preprocessor",
];

/// Decorators that have nothing to do with requests.
const EVENTS: &[&str] = &[
    "after_request",
    "teardown_request",
    "teardown_appcontext",
    "after_app_request",
    "on_event",
    "listener",
    "on_response",
    "context_processor",
    "app_context_processor",
    "template_filter",
    "app_template_filter",
    "template_global",
    "cli",
    "before_first_request",
    "url_defaults",
    "shell_context_processor",
    "websocket",
    "websocket_route",
    "before_server_start",
    "after_server_start",
    "before_server_stop",
    "after_server_stop",
    "main_process_start",
    "main_process_stop",
    "signal",
    "teardown_app_request",
    "before_serving",
    "after_serving",
    "record",
    "record_once",
    "user_loader",
    "on",
    "add_task",
    "app_template_global",
];

/// A handler that serves files.
pub(super) fn static_files() -> Val {
    Val::ext("%static", &[])
}

pub(super) fn is_static(val: &Val) -> bool {
    val.ext_name().is_some_and(|(p, _)| p == "%static")
        || called(val).is_some_and(|(_, n)| n == "StaticFiles")
}

impl Py {
    pub fn new_router(
        &self,
        framework: &'static str,
        is_app: bool,
        prefix: PathText,
        options: Option<Val>,
        at: Option<&Nd>,
    ) -> Rc<Router> {
        let id = self.routers.borrow().len();
        let router = Rc::new(Router {
            id,
            framework,
            is_app,
            file: at.map(|n| n.f.rel.clone()).unwrap_or_default(),
            line: at.map_or(0, Nd::line),
            place: at.map_or(0, |n| n.i),
            data: RefCell::new(RouterData {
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

    /// A path as text, or the code of one that is not known.
    pub fn path_text(&self, val: &Val) -> PathText {
        match val {
            Val::Nothing | Val::Null => Ok(String::new()),
            _ => self.text_of(val).ok_or_else(|| written(val)),
        }
    }

    pub(super) fn place(at: Option<&Nd>) -> (String, u32) {
        at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_route(
        &self,
        router: &Rc<Router>,
        methods: Vec<String>,
        path: PathText,
        handler: Val,
        options: Option<Val>,
        place: (String, u32),
        generic: bool,
    ) {
        router.push(Entry::Route(Rc::new(Route {
            methods,
            path,
            handlers: vec![handler],
            options,
            file: place.0,
            line: place.1,
            conditional: self.unsure.get() > 0,
            generic,
        })));
        self.registered(None);
    }

    /// Register a function, a view class or a bound view for a path.
    pub fn add_handler(
        &self,
        router: &Rc<Router>,
        methods: Option<Vec<String>>,
        path: &Val,
        handler: &Val,
        options: Option<Val>,
        place: (String, u32),
    ) {
        for path in path.items() {
            let text = self.path_text(&path);
            let methods = match &methods {
                Some(list) => list.clone(),
                None => self.methods_of(handler, router.framework),
            };
            self.put_route(
                router,
                methods,
                text,
                handler.clone(),
                options.clone(),
                place.clone(),
                false,
            );
        }
    }

    /// The methods a handler takes when the route does not say.
    pub fn methods_of(&self, handler: &Val, framework: &str) -> Vec<String> {
        let class = match handler {
            Val::Class(class) => Some(Rc::clone(class)),
            Val::Inst(inst) => Some(Rc::clone(&inst.class)),
            Val::Map(_) => match handler.entry("%view") {
                Some(Val::Class(class)) => Some(class),
                _ => None,
            },
            _ => None,
        };
        if let Some(class) = &class {
            let found = self.verbs_of(class);
            if !found.is_empty() {
                return found.into_iter().map(|(m, _)| m).collect();
            }
        }
        if let (true, Some(class)) = (
            framework.starts_with("flask") || framework == "apiflask",
            &class,
        ) {
            // One function for every method of the list.
            if class.find_method("dispatch_request").is_some() {
                if let Some(list) = class.find_fixed("methods") {
                    return method_list(&list);
                }
            }
        }
        if let Val::Func(func) = handler {
            // view.methods = ['GET', 'POST']
            if let Some(list) = func.prop("methods") {
                return method_list(&list);
            }
        }
        if let Some(list) = super::extensions::view_methods(handler) {
            return list;
        }
        if framework == "starlette" && matches!(handler, Val::Class(_) | Val::Inst(_)) {
            return vec!["ANY".to_owned()];
        }
        vec!["GET".to_owned()]
    }

    /// Methods of a class that are named after a method of HTTP.
    pub fn verbs_of(&self, class: &Rc<Class>) -> Vec<(String, Rc<Func>)> {
        let mut out: Vec<(String, Rc<Func>)> = Vec::new();
        for name in VERBS {
            if let Some(func) = class.find_method(name) {
                out.push((name.to_uppercase(), func));
            }
        }
        let allowed = class
            .find_fixed("http_method_names")
            .or_else(|| class.find_fixed("methods"))
            .map(|v| method_list(&v))
            .filter(|l| !l.is_empty());
        if let Some(allowed) = allowed {
            out.retain(|(m, _)| allowed.contains(m));
        }
        out
    }

    pub fn add_static(&self, router: &Rc<Router>, path: PathText, place: (String, u32)) {
        let path = path.map(|p| format!("{}/{{path}}", p.trim_end_matches('/')));
        self.put_route(
            router,
            vec!["GET".to_owned()],
            path,
            static_files(),
            None,
            place,
            false,
        );
    }

    /// Put a router, an application or a folder of files below a path.
    pub fn mount(
        &self,
        router: &Rc<Router>,
        path: PathText,
        child: &Val,
        given: Option<Val>,
        at: Option<&Nd>,
    ) {
        if is_static(child) {
            self.add_static(router, path, Self::place(at));
            return;
        }
        // WSGIMiddleware(app), CORSMiddleware(app, ...)
        let inner = match (self.as_router(child), child.as_call()) {
            (Some(router), _) => Some(router),
            (None, Some((_, args, named))) => args
                .iter()
                .chain(named.iter().map(|(_, v)| v))
                .find_map(|a| self.as_router(a)),
            _ => None,
        };
        let inner = inner.or_else(|| self.wrapped_app(child)?.as_router());
        if let (None, Some(methods)) = (&inner, super::extensions::one_address(child)) {
            let handler = Val::opaque(at);
            for method in methods {
                self.put_route(
                    router,
                    vec![method],
                    path.clone(),
                    handler.clone(),
                    None,
                    Self::place(at),
                    false,
                );
            }
            self.registered(at);
            return;
        }
        let raw = if inner.is_none() {
            self.raw_app(child)
        } else {
            None
        };
        if let Some(raw) = raw {
            let path = path.map(|p| format!("{}/{{path}}", p.trim_end_matches('/')));
            self.put_route(
                router,
                vec!["ANY".to_owned()],
                path,
                raw,
                given,
                Self::place(at),
                false,
            );
            self.registered(at);
            return;
        }
        let Some(inner) = inner else {
            let (file, line) = Self::place(at);
            self.look_at(
                &file,
                line,
                &format!("{} {}", path.unwrap_or_else(|e| e), written(child)),
                "What is mounted here could not be followed.",
            );
            return;
        };
        let copies = matches!(router.framework, "fastapi") && !inner.is_app
            || inner.prop("%table").is_some();
        inner.data.borrow_mut().mounted = true;
        if inner.is_app && router.framework == "fastapi" {
            inner.data.borrow_mut().detached = true;
        }
        router.push(Entry::Mount(Rc::new(Mount {
            path,
            limit: copies.then(|| inner.len()),
            child: inner,
            handlers: Vec::new(),
            options: given,
        })));
        self.registered(at);
    }

    pub fn add_use(&self, router: &Rc<Router>, handler: Val) {
        router.push(Entry::Use(Rc::new(Use {
            path: None,
            handlers: vec![handler],
        })));
    }

    /// A decorator that waits for the function it is put on.
    pub fn pending(
        &self,
        router: &Rc<Router>,
        methods: Option<Vec<String>>,
        path: Val,
        given: &Given,
        at: Option<&Nd>,
    ) -> Val {
        let (file, line) = Self::place(at);
        let mut items = vec![
            ("%pending".to_owned(), Val::Router(Rc::clone(router))),
            ("%path".to_owned(), path),
            ("%options".to_owned(), given.table()),
            ("%file".to_owned(), Val::str(file)),
            ("%line".to_owned(), Val::Int(i64::from(line))),
        ];
        if let Some(methods) = methods {
            items.push((
                "%methods".to_owned(),
                Val::list(methods.iter().map(Val::str).collect()),
            ));
        }
        Val::map(items)
    }

    fn settle(&self, waiting: &Val, target: &Val) {
        let Some(router) = waiting.entry("%pending").and_then(|r| r.as_router()) else {
            return;
        };
        let place = (
            waiting
                .entry("%file")
                .and_then(|f| f.as_str())
                .unwrap_or_default(),
            waiting
                .entry("%line")
                .and_then(|l| l.as_int())
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
        );
        let methods = waiting.entry("%methods").map(|m| method_list(&m));
        let options = waiting.entry("%options");
        let path = waiting.entry("%path").unwrap_or(Val::Nothing);
        if router.framework == "bottle" && path.is_nothing() {
            // Bottle makes the path from the name and the arguments.
            if let Val::Func(func) = target {
                for path in self.bottle_paths(func) {
                    self.add_handler(
                        &router,
                        methods.clone(),
                        &Val::str(path),
                        target,
                        options.clone(),
                        place.clone(),
                    );
                }
                return;
            }
        }
        let path = match (&path, target) {
            (Val::Nothing, Val::Class(class)) => class.find_fixed("path").unwrap_or(path),
            _ => path,
        };
        if path.is_nothing() {
            self.add_handler(&router, methods, &Val::str(""), target, options, place);
        } else {
            self.add_handler(&router, methods, &path, target, options, place);
        }
    }

    fn bottle_paths(&self, func: &Rc<Func>) -> Vec<String> {
        let mut path = format!("/{}", func.name.replace("__", "/").trim_start_matches('/'));
        let params = self.params_of(&func.nd);
        let needed = params.iter().filter(|p| p.default.is_none()).count();
        let mut out = Vec::new();
        for param in params.iter().take(needed) {
            path.push_str(&format!("/<{}>", param.name));
        }
        out.push(path.clone());
        for param in params.iter().skip(needed) {
            path.push_str(&format!("/<{}>", param.name));
            out.push(path.clone());
        }
        out
    }

    // ----- Decorators -----

    /// app.get("/dogs")(show) says the same as the decorator.
    pub fn settle_call(&self, waiting: &Val, target: &Val, at: &Nd) -> Val {
        self.mark_reached(at.id());
        self.settle(waiting, target);
        target.clone()
    }

    /// Put a decorator on a function or a class. None when it only wraps.
    pub fn decorate(&self, dec: &Val, target: &Val, mark: &Nd) -> Option<Val> {
        if self.following() {
            return None;
        }
        if dec.entry("%pending").is_some() {
            self.mark_reached(mark.id());
            self.settle(dec, target);
            return Some(target.clone());
        }
        if let Some(kind) = dec.entry("%hook").and_then(|k| k.as_str()) {
            self.mark_reached(mark.id());
            let router = dec.entry("%router").and_then(|r| r.as_router());
            let args = dec.entry("%args").map(|a| a.items()).unwrap_or_default();
            self.hook(router.as_ref(), &kind, &args, target);
            return Some(target.clone());
        }
        if dec.entry("%event").is_some() {
            if let Some(app) = dec.entry("%starts") {
                self.at_start(target, &app);
            }
            self.mark_reached(mark.id());
            return Some(target.clone());
        }
        // An object of a class made from view_config
        let base = dec
            .entry("%base")
            .filter(|b| b.origin().is_some_and(|(p, _)| p == "pyramid"));
        let dec = base.as_ref().unwrap_or(dec);
        let origin = dec.origin().map(|(p, n)| (p.to_owned(), n));
        if let Some((pkg, name)) = &origin {
            match (pkg.as_str(), last(name)) {
                (
                    "pyramid" | "cornice",
                    "view_config"
                    | "resource"
                    | "exception_view_config"
                    | "notfound_view_config"
                    | "forbidden_view_config",
                ) => {
                    self.mark_reached(mark.id());
                    let entry = Val::list(vec![
                        dec.clone(),
                        target.clone(),
                        Val::str(&mark.f.rel),
                        Val::Int(i64::from(mark.line())),
                    ]);
                    self.collect("pyramid:views", entry);
                    return None;
                }
                ("litestar" | "starlite" | "ninja_extra" | "rest_framework", _) => {
                    self.mark_reached(mark.id());
                    // The line of a route is that of its decorator.
                    return None;
                }
                _ => {}
            }
        }
        self.generic_decorator(dec, target, mark, origin.is_some())
    }

    pub fn collect(&self, key: &str, val: Val) {
        let mut shared = self.shared.borrow_mut();
        match shared.get(key) {
            Some(Val::List(list)) => list.borrow_mut().push(val),
            _ => {
                shared.insert(key.to_owned(), Val::list(vec![val]));
            }
        }
    }

    /// @something('/path', methods=[...]) of a library that is not known.
    fn generic_decorator(&self, dec: &Val, target: &Val, mark: &Nd, library: bool) -> Option<Val> {
        let (of, args, named) = dec.as_call()?;
        let given = Given {
            args: args.to_vec(),
            named: named.to_vec(),
        };
        let word = match of.as_member() {
            Some((_, name)) => name.to_owned(),
            None => last(&of.ext_name()?.1).to_owned(),
        };
        let known = of
            .origin()
            .is_some_and(|(p, _)| super::replies::keeps(p, "") && p != "%operator");
        if known {
            return None;
        }
        let method = verb(&word);
        let route_word = matches!(
            word.as_str(),
            "route" | "api_route" | "endpoint" | "expose" | "path" | "handler" | "url" | "http"
        );
        if method.is_none() && !route_word {
            return None;
        }
        let path = given
            .args
            .first()
            .cloned()
            .or_else(|| given.name("path"))
            .or_else(|| given.name("rule"))?;
        let is_path = path.as_str().is_some_and(|p| p.starts_with('/'));
        if !is_path || !target.is_callable() || !library && of.as_member().is_none() {
            return None;
        }
        let methods = method
            .map(|m| vec![m])
            .or_else(|| {
                given
                    .name("methods")
                    .or_else(|| given.name("method"))
                    .map(|m| method_list(&m))
            })
            .unwrap_or_else(|| self.methods_of(target, "generic"));
        self.mark_reached(mark.id());
        if of
            .origin()
            .is_some_and(|(p, _)| matches!(p, "flask_classful" | "flask_classy"))
        {
            // Its class puts it on an application.
            return None;
        }
        // A view of a library stands below a path the library gives it.
        let mut near = mark.parent();
        while let Some(nd) = near
            .as_ref()
            .filter(|n| !n.is("class_definition") && !n.is("function_definition"))
        {
            near = nd.parent();
        }
        let view =
            near.is_some_and(|nd| nd.is("class_definition") && nd.field("superclasses").is_some());
        if view && library {
            self.look(
                mark,
                "The path of the class around this route is not known.",
            );
            return Some(target.clone());
        }
        let place = (mark.f.rel.clone(), mark.line());
        let router = self.generic_router();
        self.put_route(
            &router,
            methods,
            self.path_text(&path),
            target.clone(),
            None,
            place,
            true,
        );
        Some(target.clone())
    }

    pub fn generic_router(&self) -> Rc<Router> {
        if let Some(Val::Router(router)) = self.shared.borrow().get("generic") {
            return Rc::clone(router);
        }
        let router = self.new_router("generic", true, Ok(String::new()), None, None);
        self.shared
            .borrow_mut()
            .insert("generic".to_owned(), Val::Router(Rc::clone(&router)));
        router
    }

    /// server.add_route('/path', handler) on something that is not known.
    pub fn generic_call(&self, owner: &Val, name: &str, given: &Given, nd: &Nd) {
        if self.following() || self.as_router(owner).is_some() {
            return;
        }
        if owner.origin().is_some_and(|(p, _)| {
            super::replies::keeps(p, "")
                || matches!(
                    p,
                    "requests"
                        | "httpx"
                        | "responses"
                        | "urllib3"
                        | "respx"
                        | "locust"
                        | "cherrypy"
                )
        }) {
            return;
        }
        let method = verb(name);
        let adds = matches!(
            name,
            "add_route"
                | "route"
                | "add_url_rule"
                | "register_route"
                | "add_handler"
                | "add_endpoint"
                | "handle"
        );
        if method.is_none() && !adds {
            return;
        }
        let texts: Vec<(usize, String)> = given
            .args
            .iter()
            .enumerate()
            .filter_map(|(i, a)| Some((i, a.as_str()?)))
            .collect();
        let Some((_, path)) = texts.iter().find(|(_, t)| t.starts_with('/')).cloned() else {
            return;
        };
        let handler = given
            .args
            .iter()
            .chain(given.named.iter().map(|(_, v)| v))
            .find(|a| matches!(a, Val::Func(_)));
        let Some(handler) = handler else { return };
        let methods = method
            .map(|m| vec![m])
            .or_else(|| {
                given
                    .name("methods")
                    .or_else(|| given.name("method"))
                    .map(|m| method_list(&m))
            })
            .or_else(|| texts.iter().find_map(|(_, t)| verb(t)).map(|m| vec![m]))
            .unwrap_or_else(|| vec!["ANY".to_owned()]);
        let router = self.generic_router();
        let place = (nd.f.rel.clone(), nd.line());
        self.put_route(
            &router,
            methods,
            Ok(path),
            handler.clone(),
            None,
            place,
            true,
        );
        self.mark_reached(nd.id());
    }

    pub fn function_method(
        &self,
        _func: &Rc<Func>,
        _name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        self.outside(&given);
        Val::opaque(at)
    }

    /// Remember what answers an exception or a status, for one part of the
    /// application or for all of it.
    pub fn keep_failure(&self, router: Option<&Rc<Router>>, what: Val, handler: Val) {
        match router {
            Some(router) => {
                let mut list = router
                    .prop("%failures")
                    .map(|l| l.items())
                    .unwrap_or_default();
                list.push(Val::list(vec![what, handler]));
                router.set_prop("%failures", Val::list(list));
            }
            None => self.failures.borrow_mut().push((what, handler)),
        }
    }

    /// Something that runs around the handlers, or answers failures.
    fn hook(&self, router: Option<&Rc<Router>>, kind: &str, args: &[Val], target: &Val) {
        match kind {
            "errorhandler" | "app_errorhandler" | "exception_handler" | "exception" | "error" => {
                for what in args.iter().flat_map(|a| a.items()) {
                    self.keep_failure(
                        router.filter(|_| kind != "app_errorhandler"),
                        what,
                        target.clone(),
                    );
                }
            }
            "hook" => {
                if args.first().and_then(Val::as_str).as_deref() == Some("before_request") {
                    if let Some(router) = router {
                        self.add_use(router, target.clone());
                    }
                }
            }
            "endpoint" => {
                let name = args.first().and_then(Val::as_str);
                if let (Some(router), Some(name)) = (router, name) {
                    let mut views = router
                        .prop("view_functions")
                        .map(|v| v.entries())
                        .unwrap_or_default();
                    views.push((name, target.clone()));
                    router.set_prop("view_functions", super::interp::open_map(views));
                }
            }
            "before_app_request" => {
                // Runs for the whole application, not only for the blueprint.
                if let Some(router) = router {
                    let mut list = router
                        .prop("%app_hooks")
                        .map(|l| l.items())
                        .unwrap_or_default();
                    list.push(target.clone());
                    router.set_prop("%app_hooks", Val::list(list));
                }
            }
            "url_value_preprocessor" | "app_url_value_preprocessor" => {
                if let Some(router) = router {
                    self.add_use(
                        router,
                        Val::map(vec![("%values".to_owned(), target.clone())]),
                    );
                }
            }
            "middleware" | "on_request"
                if args.first().and_then(Val::as_str).as_deref() == Some("response") => {}
            _ => {
                if let Some(router) = router {
                    let mut wrapped = target.clone();
                    // A function with (request, call_next) goes around.
                    if kind == "middleware" && matches!(router.framework, "fastapi" | "starlette") {
                        wrapped = Val::map(vec![("%around".to_owned(), target.clone())]);
                    }
                    self.add_use(router, wrapped);
                }
            }
        }
    }

    // ----- Making routers -----

    /// Functions and classes of the known libraries.
    pub fn framework_call(
        &self,
        pkg: &str,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        if let Some(val) = self.response_call(pkg, name, given) {
            return Some(val);
        }
        let word = last(name);
        if let Some(val) = self.row_call(word, given) {
            return Some(val);
        }
        // The parser objects of webargs are attributes of its modules.
        if (pkg, word) == ("webargs", "parse") {
            let schema = given.args.first().cloned().unwrap_or(Val::Nothing);
            return Some(self.webargs(&schema, given));
        }
        if matches!(
            (pkg, word),
            ("flask_restful" | "flask_restx", "RequestParser")
        ) {
            return Some(Val::map(vec![(
                "%parser".to_owned(),
                Val::list(Vec::new()),
            )]));
        }
        if self.following() {
            return None;
        }
        let table = Some(given.table());
        let no_prefix = || Ok(String::new());
        let app = |framework: &'static str| {
            Val::Router(self.new_router(
                framework,
                true,
                Ok(String::new()),
                Some(given.table()),
                at,
            ))
        };
        let prefix = |key: &str| {
            given
                .name(key)
                .map_or_else(|| Ok(String::new()), |p| self.path_text(&p))
        };
        if pkg == "fastapi_crudrouter" && word.ends_with("CRUDRouter") {
            return Some(self.crud_router(given, at));
        }
        self.unread_extension(pkg, word, at);
        // PrometheusMetrics(app)
        if pkg == "prometheus_flask_exporter" && word.ends_with("PrometheusMetrics") {
            self.flask_numbers(given, given, at);
            return None;
        }
        if pkg == "strawberry" && name.contains("fastapi") && word == "GraphQLRouter" {
            return Some(self.graphql_router(given, at));
        }
        Some(match (pkg, word) {
            ("fastapi_versioning", "VersionedFastAPI") => return self.with_versions(given),
            ("fastapi", "FastAPI") => {
                let made = app("fastapi");
                self.setup(&made, given);
                made
            }
            ("fastapi", "APIRouter") | ("fastapi_utils" | "fastapi_restful", "InferringRouter") => {
                let made =
                    Val::Router(self.new_router("fastapi", false, prefix("prefix"), table, at));
                self.setup(&made, given);
                made
            }
            ("starlette", "Starlette") => {
                let made = app("starlette");
                // Starlette(debug, routes, middleware, ..)
                let mut given = given.clone();
                for (i, name) in ["routes", "middleware", "exception_handlers"]
                    .iter()
                    .enumerate()
                {
                    if let Some(val) = given.args.get(i + 1).cloned() {
                        given.named.push(((*name).to_owned(), val));
                    }
                }
                let given = &given;
                self.setup(&made, given);
                made
            }
            ("starlette", "Router") => {
                let made = Val::Router(self.new_router("starlette", false, no_prefix(), table, at));
                let mut given = given.clone();
                if let Some(routes) = given.args.first().cloned() {
                    given.named.push(("routes".to_owned(), routes));
                }
                self.setup(&made, &given);
                made
            }
            (
                "starlette" | "fastapi",
                "Route" | "APIRoute" | "Mount" | "Host" | "WebSocketRoute",
            ) => self.entry_of(word, given, at),
            (
                "flask" | "quart" | "flask_openapi3" | "apiflask",
                "Flask" | "Quart" | "OpenAPI" | "APIFlask",
            ) => {
                let made = app(if pkg == "apiflask" {
                    "apiflask"
                } else {
                    "flask"
                });
                if let Val::Router(router) = &made {
                    self.flask_folder(router, given, at);
                }
                made
            }
            (
                "flask" | "quart" | "flask_smorest" | "flask_openapi3" | "apiflask",
                "Blueprint" | "APIBlueprint",
            ) => {
                let framework = match pkg {
                    "flask_smorest" => "flask-smorest",
                    "apiflask" => "apiflask",
                    _ => "flask",
                };
                let made = self.new_router(framework, false, no_prefix(), table, at);
                self.flask_folder(&made, given, at);
                Val::Router(made)
            }
            // Applications side by side, each below a path of its own.
            ("werkzeug", "DispatcherMiddleware") => {
                let all = self.new_router("flask", true, no_prefix(), None, at);
                if let Some(app) = given.args.first().and_then(|a| self.as_router(a)) {
                    // The first one takes what is left; it stays as it is.
                    all.set_prop("%app", Val::Router(app));
                }
                for (path, child) in given
                    .get(1, "mounts")
                    .map(|m| m.entries())
                    .unwrap_or_default()
                {
                    self.mount(&all, Ok(path), &child, None, at);
                }
                given.args.first().cloned().unwrap_or(Val::Router(all))
            }
            ("flask_restful" | "flask_restx" | "flask_smorest", "Api") => {
                let framework = match pkg {
                    "flask_restful" => "flask-restful",
                    "flask_restx" => "flask-restx",
                    _ => "flask-smorest",
                };
                let api = self.new_router(framework, false, prefix("prefix"), table, at);
                let made = Val::Router(Rc::clone(&api));
                if let Some(app) = given.get(0, "app").or_else(|| given.name("blueprint")) {
                    self.api_on(&api, &app, at);
                }
                made
            }
            ("flask_restx", "Namespace") => {
                let default = given.text(0, "name").map(|n| format!("/{n}"));
                let path = match given.name("path") {
                    Some(path) => self.path_text(&path),
                    None => default.ok_or_else(String::new),
                };
                let ns = self.new_router("flask-restx", false, no_prefix(), table, at);
                ns.set_prop("%path", path.map_or_else(|_| Val::opaque(at), Val::str));
                Val::Router(ns)
            }
            ("aiohttp", "Application") => {
                let made = app("aiohttp");
                self.setup(&made, given);
                made
            }
            // app.router.register_resource(web.StaticResource('/files', folder))
            ("aiohttp", "StaticResource") => {
                let path = self.path_text(&given.get(0, "prefix").unwrap_or(Val::Nothing));
                let made = self.new_router("aiohttp", false, no_prefix(), table, at);
                self.add_static(&made, path, Self::place(at));
                Val::Router(made)
            }
            ("aiohttp", "RouteTableDef") => {
                let table = self.new_router("aiohttp", false, no_prefix(), table, at);
                table.set_prop("%table", Val::Bool(true));
                Val::Router(table)
            }
            (
                "aiohttp",
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "route" | "view"
                | "static",
            ) if name.starts_with("web.") => self.entry_of(word, given, at),
            ("tornado", "Application" | "RuleRouter" | "ReversibleRuleRouter") => {
                let app = self.new_router("tornado", true, no_prefix(), table, at);
                if let Some(list) = given.get(0, "handlers").or_else(|| given.name("rules")) {
                    self.tornado_rules(&app, &list, at);
                }
                // Application(static_path=...) serves that folder by itself.
                if given.name("static_path").is_some_and(|p| !p.is_nothing()) {
                    let url = given.name("static_url_prefix").and_then(|u| u.as_str());
                    let url = url.unwrap_or_else(|| "/static/".to_owned());
                    let path = Ok(format!("{url}(?P<path>.*)"));
                    self.put_route(
                        &app,
                        vec!["GET".to_owned()],
                        path,
                        static_files(),
                        None,
                        Self::place(at),
                        false,
                    );
                }
                Val::Router(app)
            }
            ("tornado", "URLSpec" | "url" | "Rule") => {
                let list = Val::list(given.args.clone());
                Val::map(vec![
                    ("%rule".to_owned(), list),
                    ("%named".to_owned(), Val::map(given.named.clone())),
                    (
                        "%line".to_owned(),
                        at.map_or(Val::Nothing, |n| Val::Int(i64::from(n.line()))),
                    ),
                ])
            }
            ("sanic", "Sanic") => app("sanic"),
            ("sanic", "Blueprint") => {
                let path = given
                    .get(1, "url_prefix")
                    .filter(|p| !p.is_nothing() && !matches!(p, Val::Null));
                let path = path.map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                Val::Router(self.new_router("sanic", false, path, table, at))
            }
            ("sanic", "BlueprintGroup") => {
                let group =
                    self.new_router("sanic", false, slashed(prefix("url_prefix")), table, at);
                Val::Router(group)
            }
            ("sanic", "group") if name.ends_with("Blueprint.group") => {
                let group =
                    self.new_router("sanic", false, slashed(prefix("url_prefix")), table, at);
                for child in given.args.iter().flat_map(|a| a.items()) {
                    self.mount(&group, self.group_gap(&child), &child, None, at);
                }
                Val::Router(group)
            }
            ("falcon", "App" | "API") => {
                let made = app("falcon");
                self.setup(&made, given);
                made
            }
            ("bottle", "Bottle") => app("bottle"),
            ("bottle", _) => return self.bottle_function(word, given, at),
            ("litestar" | "starlite", "Litestar" | "Starlite" | "Router") => {
                let is_app = word != "Router";
                // Router(path, *, route_handlers), Litestar(route_handlers, ...)
                let (path, list) = if is_app {
                    (given.name("path"), given.get(0, "route_handlers"))
                } else {
                    (given.get(0, "path"), given.name("route_handlers"))
                };
                let path = path.map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                let router = self.new_router("litestar", is_app, path, table, at);
                if let Some(list) = list {
                    for one in list.items() {
                        self.litestar_add(&router, &one, at);
                    }
                }
                if is_app {
                    self.litestar_plugins(&router, given, at);
                }
                Val::Router(router)
            }
            ("litestar" | "starlite", "create_static_files_router" | "StaticFilesConfig") => {
                let router = self.new_router("litestar", false, no_prefix(), table, at);
                let path = given.get(0, "path").unwrap_or(Val::Nothing);
                self.add_static(&router, self.path_text(&path), Self::place(at));
                Val::Router(router)
            }
            (
                "ninja" | "ninja_extra",
                "NinjaAPI" | "NinjaExtraAPI" | "Router" | "RouterPaginated",
            ) => {
                let router = self.new_router("django-ninja", false, no_prefix(), table, at);
                if name.ends_with("RouterPaginated") {
                    router.set_prop("%paged", Val::Bool(true));
                }
                Val::Router(router)
            }
            ("pyramid", "Configurator") => {
                let router = self.new_router("pyramid", true, no_prefix(), table, at);
                self.pyramid_setup(given);
                if let Some(prefix) = given.name("route_prefix") {
                    router.set_prop("%prefix", prefix);
                }
                self.pyramid_included(&router, at);
                Val::Router(router)
            }
            ("cornice", "Service") => {
                let path = given.get(1, "path").unwrap_or(Val::Nothing);
                let router = self.new_router("pyramid", true, self.path_text(&path), table, at);
                router.set_prop("%service", Val::Bool(true));
                if let Some(route) = given.name("pyramid_route") {
                    router.set_prop("%route", route);
                }
                Val::Router(router)
            }
            ("rest_framework" | "rest_framework_nested" | "rest_framework_extensions", _)
                if word.ends_with("Router") && word != "BaseRouter" =>
            {
                self.drf_router(word, given, at)
            }
            // Adds the same paths with an ending such as .json to the list.
            ("rest_framework", "format_suffix_patterns") => given.get(0, "urlpatterns")?,
            (
                "django",
                "path" | "re_path" | "url" | "patterns" | "include" | "static" | "i18n_patterns"
                | "register_converter" | "RoutePattern" | "RegexPattern" | "URLPattern"
                | "URLResolver",
            ) => self.django_url(word, given, at)?,
            ("starlette", "register_url_convertor") => {
                let word = given.text(0, "key")?;
                self.keep_converter("starlette", &word, given.get(1, "convertor")?);
                Val::Null
            }
            ("django", "get_app_config") => self.app_config(&given.text(0, "app_label")?)?,
            ("django", "get_user_model") => self.user_model()?,
            ("django", "get_object_or_404") => return None,
            _ => return None,
        })
    }

    /// Routes, middleware and dependencies given when the object is made.
    fn setup(&self, made: &Val, given: &Given) {
        let Some(router) = made.as_router() else {
            return;
        };
        for one in given.name("routes").map(|r| r.items()).unwrap_or_default() {
            self.add_entry(&router, &one);
        }
        if let Some(func) = given.name("lifespan") {
            self.at_start(&func, made);
        }
        for func in given
            .name("on_startup")
            .map(|f| f.items())
            .unwrap_or_default()
        {
            self.at_start(&func, made);
        }
        for key in ["middleware", "middlewares"] {
            for one in given.name(key).map(|r| r.items()).unwrap_or_default() {
                self.add_use(&router, one);
            }
        }
        if let Some(handlers) = given.name("exception_handlers") {
            for (what, handler) in self.failure_table(&handlers) {
                self.keep_failure(Some(&router), what, handler);
            }
        }
    }

    /// {404: handler, SomeError: handler}
    pub fn failure_table(&self, table: &Val) -> Vec<(Val, Val)> {
        let Val::Map(map) = table else {
            return Vec::new();
        };
        let items = map.items.borrow().clone();
        items
            .into_iter()
            .map(|(what, handler)| {
                let key = match (what.parse::<i64>(), self.class_named(&what, usize::MAX)) {
                    (Ok(status), _) => Val::Int(status),
                    (_, Some(class)) => Val::Class(class),
                    _ => Val::str(&what),
                };
                (key, handler)
            })
            .collect()
    }

    /// Route(...), Mount(...), web.get(...): made first and added later.
    fn entry_of(&self, word: &str, given: &Given, at: Option<&Nd>) -> Val {
        let (file, line) = Self::place(at);
        Val::map(vec![
            ("%entry".to_owned(), Val::str(word)),
            ("%args".to_owned(), Val::list(given.args.clone())),
            ("%given".to_owned(), Val::map(given.named.clone())),
            ("%file".to_owned(), Val::str(file)),
            ("%line".to_owned(), Val::Int(i64::from(line))),
        ])
    }

    /// Add an entry made by entry_of, or a table of routes.
    pub fn add_entry(&self, router: &Rc<Router>, entry: &Val) {
        let read = self.deeper(false, || {
            self.add_entry_in(router, entry);
            true
        });
        if !read {
            self.look_at(
                &router.file,
                router.line,
                router.framework,
                crate::langs::script::INSIDE_ITSELF,
            );
        }
    }

    fn add_entry_in(&self, router: &Rc<Router>, entry: &Val) {
        if let Some(table) = self.as_router(entry) {
            self.mount(router, Ok(String::new()), &Val::Router(table), None, None);
            return;
        }
        // for route in other.routes: app.routes.append(route)
        let one = entry
            .as_member()
            .filter(|(_, name)| *name == ONE_ROUTE)
            .and_then(|(all, _)| all.as_member());
        if let Some(other) = one.and_then(|(of, _)| self.as_router(of)) {
            if !Rc::ptr_eq(&other, router) {
                self.mount(
                    router,
                    Ok(String::new()),
                    &Val::Router(other),
                    Some(moved()),
                    None,
                );
            }
            return;
        }
        let Some(word) = entry.entry("%entry").and_then(|w| w.as_str()) else {
            if !entry.is_nothing() {
                self.look_at(
                    &router.file,
                    router.line,
                    &written(entry),
                    "A route in this list could not be read.",
                );
            }
            return;
        };
        let given = Given {
            args: entry.entry("%args").map(|a| a.items()).unwrap_or_default(),
            named: entry
                .entry("%given")
                .map(|a| a.entries())
                .unwrap_or_default(),
        };
        let place = (
            entry
                .entry("%file")
                .and_then(|f| f.as_str())
                .unwrap_or_default(),
            entry
                .entry("%line")
                .and_then(|l| l.as_int())
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
        );
        let path = given
            .get(0, "path")
            .or_else(|| given.name("prefix"))
            .unwrap_or(Val::Nothing);
        let options = Some(given.table());
        match word.as_str() {
            "Route" | "APIRoute" => {
                let handler = given.get(1, "endpoint").unwrap_or(Val::Nothing);
                let methods = given
                    .name("methods")
                    .filter(|m| !m.is_nothing())
                    .map(|m| method_list(&m));
                self.add_handler(router, methods, &path, &handler, options, place);
            }
            "Mount" | "Host" => {
                let child = given
                    .get(1, "app")
                    .filter(|a| !a.is_nothing() && !matches!(a, Val::List(_)));
                let path = if word == "Host" {
                    Ok(String::new())
                } else {
                    self.path_text(&path)
                };
                let child = match child {
                    Some(child) => child,
                    None => {
                        let list = given.name("routes").unwrap_or(Val::Nothing);
                        let inner =
                            self.new_router("starlette", false, Ok(String::new()), None, None);
                        for one in list.items() {
                            self.add_entry(&inner, &one);
                        }
                        for one in given
                            .name("middleware")
                            .map(|r| r.items())
                            .unwrap_or_default()
                        {
                            self.add_use(&inner, one);
                        }
                        Val::Router(inner)
                    }
                };
                if is_static(&child) {
                    self.add_static(router, path, place);
                } else if let Some(inner) = self.wrapped_app(&child) {
                    self.mount(router, path, &inner, None, None);
                } else if let Some(raw) = self
                    .raw_app(&child)
                    .or_else(|| child.entry("%reply").map(|_| child.clone()))
                {
                    let path = path.map(|p| format!("{}/{{path}}", p.trim_end_matches('/')));
                    self.put_route(
                        router,
                        vec!["ANY".to_owned()],
                        path,
                        raw,
                        None,
                        place,
                        false,
                    );
                } else if self.as_router(&child).is_some() || child.as_call().is_some() {
                    let host = (word == "Host").then(|| given.get(0, "host")).flatten();
                    let host = host.map(|h| Val::map(vec![("host".to_owned(), h)]));
                    self.mount(router, path, &child, host, None);
                } else {
                    self.look_at(
                        &place.0,
                        place.1,
                        &written(&child),
                        "What is mounted here could not be followed.",
                    );
                }
            }
            "WebSocketRoute" => {}
            "static" => self.add_static(router, self.path_text(&path), place),
            "view" => {
                let handler = given.get(1, "handler").unwrap_or(Val::Nothing);
                self.add_handler(router, None, &path, &handler, options, place);
            }
            "route" => {
                let method = given.get(0, "method").unwrap_or(Val::Nothing);
                let path = given.get(1, "path").unwrap_or(Val::Nothing);
                let handler = given.get(2, "handler").unwrap_or(Val::Nothing);
                self.add_handler(
                    router,
                    Some(method_list(&method)),
                    &path,
                    &handler,
                    options,
                    place,
                );
            }
            method => {
                let handler = given.get(1, "handler").unwrap_or(Val::Nothing);
                self.add_handler(
                    router,
                    Some(vec![method.to_uppercase()]),
                    &path,
                    &handler,
                    options,
                    place,
                );
            }
        }
    }

    /// An Api object belongs to an application or a blueprint.
    fn api_on(&self, api: &Rc<Router>, app: &Val, at: Option<&Nd>) {
        let Some(app) = self.as_router(app) else {
            return;
        };
        api.set_prop("%app", Val::Router(Rc::clone(&app)));
        if api.framework != "flask-smorest" {
            self.mount(
                &app,
                Ok(String::new()),
                &Val::Router(Rc::clone(api)),
                None,
                at,
            );
        }
        api.data.borrow_mut().mounted = true;
    }

    // ----- Methods of routers -----

    /// A word for paths that the router is told by a call.
    fn told_converter(&self, name: &str, given: &Given) -> Option<Val> {
        let word = given.args.first().and_then(Val::as_str)?;
        let (family, val) = if name == "add_filter" {
            ("bottle", given.args.get(1).cloned()?)
        } else {
            let table = vec![
                (
                    "cast".to_owned(),
                    given.get(1, "cast").unwrap_or(Val::Nothing),
                ),
                (
                    "pattern".to_owned(),
                    given.get(2, "pattern").unwrap_or(Val::Nothing),
                ),
            ];
            ("sanic", Val::map(table))
        };
        self.keep_converter(family, &word, val);
        Some(Val::Null)
    }

    pub fn router_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        if self.following() {
            if matches!(name, "abort") {
                return self
                    .response_call("flask_restx", "abort", &given)
                    .unwrap_or(Val::Nothing);
            }
            // The application of Flask has some of its helpers as methods.
            let helper = match name {
                "response_class" => "Response",
                "make_response" | "redirect"
                    if matches!(router.framework, "flask" | "apiflask") =>
                {
                    name
                }
                _ => "",
            };
            if let Some(made) = self
                .response_call("flask", helper, &given)
                .filter(|_| !helper.is_empty())
            {
                return made;
            }
            self.outside(&given);
            return Val::opaque(at);
        }
        let framework = router.framework;
        if framework == "sanic" && name == "register_pattern" {
            return self.told_converter(name, &given).unwrap_or(Val::Null);
        }
        if EVENTS.contains(&name) {
            self.registered(at);
            let app = Val::Router(Rc::clone(router));
            let told = given.args.iter().find_map(Val::as_str);
            let starts = is_start(told.as_deref().unwrap_or(name));
            if given.args.first().is_some_and(Val::is_callable) && given.args.len() == 1 {
                if starts {
                    self.at_start(&given.args[0], &app);
                }
                return given.args[0].clone();
            }
            let mut made = vec![("%event".to_owned(), Val::Bool(true))];
            if starts {
                made.push(("%starts".to_owned(), app));
            }
            return Val::map(made);
        }
        if HOOKS.contains(&name) {
            self.registered(at);
            // Called with the function, or as a decorator with arguments.
            if let ([only], true) = (
                given.args.as_slice(),
                name != "error" && name != "exception",
            ) {
                if matches!(only, Val::Func(_)) {
                    self.hook(Some(router), name, &[], only);
                    return only.clone();
                }
            }
            return Val::map(vec![
                ("%hook".to_owned(), Val::str(name)),
                ("%router".to_owned(), Val::Router(Rc::clone(router))),
                ("%args".to_owned(), Val::list(given.args)),
            ]);
        }
        if MARKS.contains(&name) && !matches!(framework, "falcon" | "pyramid") {
            return Val::map(vec![
                ("%mark".to_owned(), Val::str(name)),
                ("%args".to_owned(), Val::list(given.args)),
                ("%given".to_owned(), Val::map(given.named)),
                ("%router".to_owned(), Val::Router(Rc::clone(router))),
            ]);
        }
        let done = match framework {
            "aiohttp" => self.aiohttp_call(router, name, &given, at),
            "tornado" => self.tornado_app_call(router, name, &given, at),
            "falcon" => self.falcon_call(router, name, &given, at),
            "sanic" => self.sanic_call(router, name, &given, at),
            "bottle" => self.bottle_call(router, name, &given, at),
            "litestar" => match name {
                "register" => {
                    for one in &given.args {
                        self.litestar_add(router, one, at);
                    }
                    Some(Val::Null)
                }
                _ => None,
            },
            "django-ninja" => self.ninja_call(router, name, &given, at),
            "pyramid" => self.pyramid_call(router, name, &given, at),
            "drf" => self.drf_call(router, name, &given, at),
            "fastapi" | "starlette" => self.starlette_call(router, name, &given, at),
            _ => self.flask_call(router, name, &given, at),
        };
        done.unwrap_or_else(|| {
            self.outside(&given);
            Val::member(Val::Router(Rc::clone(router)), name, at)
        })
    }

    fn starlette_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let path = || given.get(0, "path").unwrap_or(Val::Nothing);
        if let Some(method) = verb(name) {
            return Some(self.pending(router, Some(vec![method]), path(), given, at));
        }
        let methods = given
            .name("methods")
            .filter(|m| !m.is_nothing())
            .map(|m| method_list(&m));
        Some(match name {
            "api_route" | "route" => {
                let methods = methods.or_else(|| Some(vec!["GET".to_owned()]));
                self.pending(router, methods, path(), given, at)
            }
            "add_api_route" | "add_route" => {
                let handler = given
                    .get(1, "endpoint")
                    .or_else(|| given.name("route"))
                    .unwrap_or(Val::Nothing);
                // app.add_route("/late", late, ["PUT"])
                let methods = methods.or_else(|| given.args.get(2).map(method_list));
                self.add_handler(
                    router,
                    methods,
                    &path(),
                    &handler,
                    Some(given.table()),
                    Self::place(at),
                );
                self.registered(at);
                Val::Null
            }
            "include_router" => {
                let child = given.get(0, "router").unwrap_or(Val::Nothing);
                let prefix = given
                    .name("prefix")
                    .map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                self.mount(router, prefix, &child, Some(given.table()), at);
                Val::Null
            }
            "mount" | "host" => {
                let child = given.get(1, "app").unwrap_or(Val::Nothing);
                let prefix = if name == "host" {
                    Ok(String::new())
                } else {
                    self.path_text(&path())
                        .map(|p| p.trim_end_matches('/').to_owned())
                };
                let host = (name == "host").then(|| given.get(0, "host")).flatten();
                let host = host.map(|h| Val::map(vec![("host".to_owned(), h)]));
                self.mount(router, prefix, &child, host, at);
                Val::Null
            }
            "add_middleware" => {
                let class = given.args.first().cloned().unwrap_or(Val::Nothing);
                let made = Val::map(vec![
                    ("%middleware".to_owned(), class),
                    ("%given".to_owned(), Val::map(given.named.clone())),
                ]);
                self.add_use(router, made);
                Val::Null
            }
            "add_exception_handler" => {
                if let (Some(what), Some(handler)) = (given.args.first(), given.args.get(1)) {
                    self.keep_failure(Some(router), what.clone(), handler.clone());
                }
                Val::Null
            }
            "add_websocket_route"
            | "add_api_websocket_route"
            | "add_event_handler"
            | "url_path_for"
            | "openapi"
            | "build_middleware_stack" => {
                self.registered(at);
                Val::opaque(at)
            }
            _ => return None,
        })
    }

    /// The files a Flask application or blueprint is told to serve.
    fn flask_folder(&self, router: &Rc<Router>, given: &Given, at: Option<&Nd>) {
        let folder = match given.name("static_folder") {
            Some(folder) => folder.as_str(),
            // An application serves the folder "static" beside it without being told,
            // also when it only appears later (Flask.__init__, has_static_folder).
            None if router.is_app => Some("static".to_owned()),
            None => None,
        };
        let url = given.name("static_url_path").and_then(|u| u.as_str());
        let path = match (url, &folder) {
            (Some(url), _) if folder.is_some() || router.is_app => url,
            (None, Some(folder)) => last_part(folder.trim_end_matches('/')).to_owned(),
            _ => return,
        };
        self.add_static(
            router,
            Ok(format!("/{}", path.trim_matches('/'))),
            Self::place(at),
        );
    }

    /// app.url_map.add(Rule('/a', endpoint='a')): the function is the one that
    /// was registered under that name.
    pub fn rule_added(&self, router: &Rc<Router>, rule: Option<&Val>, at: &Nd) {
        self.registered(Some(at));
        let made = rule.and_then(|r| r.as_call()).filter(|(of, ..)| {
            of.ext_name()
                .is_some_and(|(_, n)| super::types::last(&n) == "Rule")
        });
        let Some((_, args, named)) = made else {
            self.look(at, "The rule added here could not be followed.");
            return;
        };
        let given = Given {
            args: args.to_vec(),
            named: named.to_vec(),
        };
        let endpoint = given.name("endpoint").and_then(|e| e.as_str());
        let known = router.data.borrow().entries.iter().find_map(|entry| {
            let Entry::Route(route) = entry else {
                return None;
            };
            let handler = route.handlers.last()?;
            let own = route
                .options
                .as_ref()
                .and_then(|o| o.entry("endpoint"))
                .and_then(|e| e.as_str());
            let own = own.or_else(|| match handler {
                Val::Func(func) => Some(func.name.clone()),
                _ => None,
            });
            (own.is_some() && own == endpoint).then(|| handler.clone())
        });
        let path = given.get(0, "string").unwrap_or(Val::Nothing);
        let methods = given
            .name("methods")
            .filter(|m| !m.is_nothing())
            .map(|m| method_list(&m));
        let handler = known.unwrap_or_else(|| Val::opaque(Some(at)));
        self.add_handler(
            router,
            methods,
            &path,
            &handler,
            Some(given.table()),
            Self::place(Some(at)),
        );
    }

    fn flask_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let methods = given
            .name("methods")
            .filter(|m| !m.is_nothing())
            .map(|m| method_list(&m));
        let restful = matches!(router.framework, "flask-restful" | "flask-restx");
        if let (Some(method), false) = (verb(name), restful) {
            let path = given.get(0, "rule").unwrap_or(Val::Nothing);
            return Some(self.pending(router, Some(vec![method]), path, given, at));
        }
        Some(match name {
            "route" | "resource" => {
                let path = if restful {
                    Val::list(given.args.clone())
                } else {
                    given.get(0, "rule").unwrap_or(Val::Nothing)
                };
                self.pending(router, methods, path, given, at)
            }
            "add_url_rule" => {
                let rule = given.get(0, "rule").unwrap_or(Val::Nothing);
                let handler = match given.name("redirect_to") {
                    Some(to) if !to.is_nothing() => super::replies::reply(
                        Some(308),
                        "text/html",
                        Some(Val::shaped(string_schema())),
                    ),
                    _ => given.get(2, "view_func").unwrap_or(Val::Nothing),
                };
                self.add_handler(
                    router,
                    methods,
                    &rule,
                    &handler,
                    Some(given.table()),
                    Self::place(at),
                );
                self.registered(at);
                Val::Null
            }
            // @app.endpoint("name") names the view of a rule that has none.
            "endpoint" if !restful => Val::map(vec![
                ("%hook".to_owned(), Val::str(name)),
                ("%router".to_owned(), Val::Router(Rc::clone(router))),
                ("%args".to_owned(), Val::list(given.args.clone())),
            ]),
            "add_resource" => {
                let handler = given.args.first().cloned().unwrap_or(Val::Nothing);
                let from = usize::from(
                    router.framework == "flask-restx"
                        && matches!(given.args.get(1), Some(Val::Router(_))),
                ) + 1;
                let paths = Val::list(given.args.iter().skip(from).cloned().collect());
                self.add_handler(
                    router,
                    None,
                    &paths,
                    &handler,
                    Some(given.table()),
                    Self::place(at),
                );
                self.registered(at);
                Val::Null
            }
            "register_blueprint" => {
                let child = given.get(0, "blueprint").or_else(|| given.name("blp"))?;
                let owner = match router.prop("%app") {
                    Some(Val::Router(app)) => app,
                    _ => Rc::clone(router),
                };
                let own = self
                    .as_router(&child)
                    .and_then(|c| c.prop("url_prefix").or_else(|| c.option("url_prefix")));
                let prefix = given.name("url_prefix").filter(|p| !p.is_nothing()).or(own);
                let prefix = prefix.map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                self.mount(&owner, prefix, &child, None, at);
                Val::Null
            }
            "register_api" => {
                let child = given.args.first().cloned()?;
                self.mount(router, Ok(String::new()), &child, None, at);
                Val::Null
            }
            "register_error_handler" => {
                if let (Some(what), Some(handler)) = (given.args.first(), given.args.get(1)) {
                    self.keep_failure(Some(router), what.clone(), handler.clone());
                }
                Val::Null
            }
            "init_app" if restful || router.framework == "flask-smorest" => {
                let app = given.args.first().cloned().unwrap_or(Val::Nothing);
                self.api_on(router, &app, at);
                Val::Null
            }
            "add_namespace" => {
                let child = given.get(0, "ns").unwrap_or(Val::Nothing);
                let own = self.as_router(&child).and_then(|c| c.prop("%path"));
                let path = given.get(1, "path").filter(|p| !p.is_nothing()).or(own);
                let path = path.map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                self.mount(router, path, &child, None, at);
                Val::Null
            }
            "namespace" => {
                let made = self.framework_call("flask_restx", "Namespace", given, at)?;
                let path = made.as_router().and_then(|r| r.prop("%path"));
                let path = path.map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
                self.mount(router, path, &made, None, at);
                made
            }
            "model" => Val::map(vec![
                (
                    "%name".to_owned(),
                    given.args.first().cloned().unwrap_or(Val::Nothing),
                ),
                (
                    "%fields".to_owned(),
                    given
                        .get(1, "model")
                        .unwrap_or_else(|| Val::map(Vec::new())),
                ),
            ]),
            "inherit" | "clone" | "extend" => {
                let mut fields = Vec::new();
                for part in given.args.iter().skip(1) {
                    let part = part.entry("%fields").unwrap_or_else(|| part.clone());
                    fields.extend(part.entries());
                }
                Val::map(vec![
                    (
                        "%name".to_owned(),
                        given.args.first().cloned().unwrap_or(Val::Nothing),
                    ),
                    ("%fields".to_owned(), Val::map(fields)),
                ])
            }
            "parser" => Val::map(vec![("%parser".to_owned(), Val::list(Vec::new()))]),
            "schema_model" => given
                .args
                .get(1)
                .and_then(|s| s.to_json())
                .map_or_else(|| Val::opaque(at), Val::shaped),
            "as_list" => Val::map(vec![("%list".to_owned(), given.args.first().cloned()?)]),
            "wsgi_app" | "run" | "test_client" | "app_context" | "register_middleware" => {
                self.registered(at);
                Val::opaque(at)
            }
            _ => return None,
        })
    }

    fn aiohttp_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let table = router.prop("%table").is_some();
        let place = Self::place(at);
        let options = Some(given.table());
        if let (Some(_), true) = (
            verb(name).or_else(|| (name == "view").then(String::new)),
            table,
        ) {
            let path = given.get(0, "path").unwrap_or(Val::Nothing);
            let methods = verb(name).map(|m| vec![m]);
            return Some(self.pending(router, methods, path, given, at));
        }
        if let Some(method) = name.strip_prefix("add_").and_then(verb) {
            let path = given.get(0, "path").unwrap_or(Val::Nothing);
            let handler = given.get(1, "handler").unwrap_or(Val::Nothing);
            self.add_handler(router, Some(vec![method]), &path, &handler, options, place);
            self.registered(at);
            return Some(Val::opaque(at));
        }
        Some(match name {
            "route" if table => {
                let methods = given.get(0, "method").map(|m| method_list(&m));
                self.pending(
                    router,
                    methods,
                    given.get(1, "path").unwrap_or(Val::Nothing),
                    given,
                    at,
                )
            }
            "static" if table => {
                let path = given.get(0, "prefix").unwrap_or(Val::Nothing);
                self.add_static(router, self.path_text(&path), place);
                Val::Null
            }
            "add_route" => {
                let method = given.get(0, "method").unwrap_or(Val::Nothing);
                let resource = router.prop("%resource").is_some();
                let (path, handler) = if resource {
                    (Val::str(""), given.get(1, "handler"))
                } else {
                    (
                        given.get(1, "path").unwrap_or(Val::Nothing),
                        given.get(2, "handler"),
                    )
                };
                let handler = handler.unwrap_or(Val::Nothing);
                let mut methods = method_list(&method);
                if methods == ["ANY"] && self.class_of(&handler).is_some() {
                    // A view class answers what it has.
                    methods = self.methods_of(&handler, "aiohttp");
                }
                self.add_handler(router, Some(methods), &path, &handler, options, place);
                self.registered(at);
                Val::opaque(at)
            }
            "register_resource" => {
                let child = given.get(0, "resource").unwrap_or(Val::Nothing);
                self.mount(router, Ok(String::new()), &child, None, at);
                Val::Null
            }
            "add_view" => {
                let path = given.get(0, "path").unwrap_or(Val::Nothing);
                let handler = given.get(1, "handler").unwrap_or(Val::Nothing);
                self.add_handler(router, None, &path, &handler, options, place);
                self.registered(at);
                Val::Null
            }
            "add_routes" => {
                let list = given.args.first().cloned().unwrap_or(Val::Nothing);
                match self.as_router(&list) {
                    Some(_) => self.mount(router, Ok(String::new()), &list, None, at),
                    None => match self.known_items(&list) {
                        Some(items) => {
                            for one in items {
                                self.add_entry(router, &one);
                            }
                        }
                        None => self.look_at(
                            &place.0,
                            place.1,
                            &written(&list),
                            "The list of routes could not be read.",
                        ),
                    },
                }
                self.registered(at);
                Val::Null
            }
            "add_static" => {
                let path = given.get(0, "prefix").unwrap_or(Val::Nothing);
                self.add_static(router, self.path_text(&path), place);
                self.registered(at);
                Val::Null
            }
            "add_resource" => {
                let path = given.get(0, "path").unwrap_or(Val::Nothing);
                let child = self.new_router("aiohttp", false, Ok(String::new()), None, at);
                child.set_prop("%resource", Val::Bool(true));
                self.mount(
                    router,
                    self.path_text(&path),
                    &Val::Router(Rc::clone(&child)),
                    None,
                    at,
                );
                Val::Router(child)
            }
            "add_subapp" | "add_domain" => {
                let path = if name == "add_domain" {
                    Ok(String::new())
                } else {
                    self.path_text(&given.get(0, "prefix").unwrap_or(Val::Nothing))
                };
                let child = given.get(1, "subapp").unwrap_or(Val::Nothing);
                self.mount(
                    router,
                    path.map(|p| p.trim_end_matches('/').to_owned()),
                    &child,
                    None,
                    at,
                );
                Val::Null
            }
            _ => return None,
        })
    }

    fn falcon_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let place = Self::place(at);
        Some(match name {
            "add_route" => {
                let path = given.get(0, "uri_template").unwrap_or(Val::Nothing);
                let handler = given.get(1, "resource").unwrap_or(Val::Nothing);
                // A module with functions on_get, on_post is a resource as well.
                let handler = match handler {
                    Val::Module(id) => self.module_as_class(id),
                    other => other,
                };
                let suffix = given.name("suffix").and_then(|s| s.as_str());
                let class = self.class_of(&handler);
                let end = suffix.as_ref().map(|s| format!("_{s}")).unwrap_or_default();
                let mut methods = Vec::new();
                if let Some(class) = &class {
                    for verb in VERBS {
                        if class.find_method(&format!("on_{verb}{end}")).is_some() {
                            methods.push(verb.to_uppercase());
                        }
                    }
                }
                self.registered(at);
                let socket = class
                    .as_ref()
                    .is_some_and(|c| c.find_method(&format!("on_websocket{end}")).is_some());
                if methods.is_empty() && socket {
                    self.collect(
                        "%sockets",
                        Val::list(vec![
                            handler,
                            Val::str(&place.0),
                            Val::Int(i64::from(place.1)),
                        ]),
                    );
                    return Some(Val::Null);
                }
                if methods.is_empty() {
                    let path = path.as_str().unwrap_or_else(|| written(&path));
                    self.look_at(
                        &place.0,
                        place.1,
                        &format!("{path} {}", written(&handler)),
                        "The resource of this route could not be followed.",
                    );
                    return Some(Val::Null);
                }
                self.add_handler(
                    router,
                    Some(methods),
                    &path,
                    &handler,
                    Some(given.table()),
                    place,
                );
                Val::Null
            }
            "add_sink" => {
                let prefix = given.get(1, "prefix").unwrap_or_else(|| Val::str("/"));
                let handler = given.get(0, "sink").unwrap_or(Val::Nothing);
                let path = self.path_text(&prefix);
                let any = vec!["ANY".to_owned()];
                if let Some(pattern) = self.sink_pattern(&prefix) {
                    let options = Val::map(vec![("%regex".to_owned(), Val::Bool(true))]);
                    self.put_route(
                        router,
                        any,
                        Ok(pattern),
                        handler,
                        Some(options),
                        place,
                        false,
                    );
                } else if path.is_ok() {
                    let path = path.map(|p| format!("{}/{{path}}", p.trim_end_matches('/')));
                    self.put_route(router, any, path, handler, None, place, false);
                } else {
                    self.look_at(
                        &place.0,
                        place.1,
                        &written(&prefix),
                        "The path is a pattern without an OpenAPI form.",
                    );
                }
                self.registered(at);
                Val::Null
            }
            "add_static_route" => {
                let path = given.get(0, "prefix").unwrap_or(Val::Nothing);
                self.add_static(router, self.path_text(&path), place);
                self.registered(at);
                Val::Null
            }
            "add_middleware" => {
                for one in given.args.iter().flat_map(|a| a.items()) {
                    self.add_use(router, one);
                }
                Val::Null
            }
            "add_error_handler" => {
                for what in given.args.first().map(|a| a.items()).unwrap_or_default() {
                    let handler = given.get(1, "handler").or_else(|| match &what {
                        Val::Class(class) => class.find_method("handle").map(Val::Func),
                        _ => None,
                    });
                    if let Some(handler) = handler {
                        self.keep_failure(Some(router), what, handler);
                    }
                }
                Val::Null
            }
            _ => return None,
        })
    }

    /// class Dogs(HTTPMethodView, attach=app, uri="/dogs")
    pub fn attach_view(&self, class: &Rc<Class>) {
        let Some(Val::Router(router)) = class.fixed("%attach").filter(|_| !self.following()) else {
            return;
        };
        let keys = [
            "host",
            "strict_slashes",
            "version",
            "name",
            "version_prefix",
        ];
        let options = keys
            .iter()
            .filter_map(|k| Some(((*k).to_owned(), class.fixed(&format!("%{k}"))?)))
            .collect();
        let path = class.fixed("%uri").unwrap_or_else(|| Val::str(""));
        let handler = Val::Class(Rc::clone(class));
        self.add_handler(
            &router,
            None,
            &path,
            &handler,
            Some(Val::map(options)),
            Self::place(Some(&class.nd)),
        );
    }

    /// The functions of a module as the methods of an object.
    fn module_as_class(&self, id: usize) -> Val {
        let module = self.module_at(id);
        self.load(&module.rel);
        let plain = (Val::ext("builtins", &["staticmethod"]), 0);
        let mut methods: Vec<(String, Rc<Func>)> = module
            .scope
            .vars
            .borrow()
            .iter()
            .filter_map(|(name, val)| match with_decorator(val, &plain.0, plain.1) {
                Val::Func(func) => Some((name.clone(), func)),
                _ => None,
            })
            .collect();
        methods.sort_by(|(a, f), (b, g)| (f.nd.line(), a).cmp(&(g.nd.line(), b)));
        let file = module
            .rel
            .trim_end_matches(".py")
            .trim_end_matches("/__init__");
        Val::Class(Rc::new(Class {
            name: last_part(file).to_owned(),
            nd: module.root.clone(),
            scope: Rc::clone(&module.scope),
            module: module.id,
            bases: Vec::new(),
            decorators: Vec::new(),
            methods: std::cell::RefCell::new(methods),
            statics: std::cell::RefCell::new(Vec::new()),
            above: std::cell::OnceCell::new(),
        }))
    }

    /// What stands between the prefix of a group and that of a blueprint in it.
    fn group_gap(&self, child: &Val) -> PathText {
        let own = self
            .as_router(child)
            .map(|c| c.data.borrow().prefix.clone());
        let bare = matches!(own, Some(Ok(p)) if !p.is_empty() && !p.starts_with('/'));
        Ok(if bare { "/".to_owned() } else { String::new() })
    }

    fn sanic_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let place = Self::place(at);
        let methods = given
            .name("methods")
            .filter(|m| !m.is_nothing())
            .map(|m| method_list(&m));
        if let Some(method) = verb(name) {
            let path = given.get(0, "uri").unwrap_or(Val::Nothing);
            return Some(self.pending(router, Some(vec![method]), path, given, at));
        }
        Some(match name {
            // Blueprint("all").group(one, two): the name before it plays no part.
            "group" => return self.framework_call("sanic", "Blueprint.group", given, at),
            "route" => {
                let methods = methods.or_else(|| given.args.get(1).map(method_list));
                self.pending(
                    router,
                    methods,
                    given.get(0, "uri").unwrap_or(Val::Nothing),
                    given,
                    at,
                )
            }
            // app.router.add(uri, methods, handler)
            "add" if given.get(2, "handler").is_some() => {
                let handler = given.get(2, "handler").unwrap_or(Val::Nothing);
                let path = given.get(0, "uri").unwrap_or(Val::Nothing);
                let methods = methods.or_else(|| given.args.get(1).map(method_list));
                self.add_handler(router, methods, &path, &handler, Some(given.table()), place);
                self.registered(at);
                Val::Null
            }
            "add_route" => {
                let handler = given.get(0, "handler").unwrap_or(Val::Nothing);
                let path = given.get(1, "uri").unwrap_or(Val::Nothing);
                let methods = methods.or_else(|| given.args.get(2).map(method_list));
                self.add_handler(router, methods, &path, &handler, Some(given.table()), place);
                self.registered(at);
                Val::Null
            }
            "static" => {
                let path = self.path_text(&given.get(0, "uri").unwrap_or(Val::Nothing));
                let file = given
                    .get(1, "file_or_directory")
                    .and_then(|f| f.as_str())
                    .or_else(|| {
                        // Path(__file__).parent / "logo.png"
                        let list = at?.field("arguments")?.kids();
                        let written = list
                            .get(1)?
                            .text()
                            .trim_end_matches([')', '"', '\''])
                            .to_owned();
                        Some(written.rsplit(['"', '\'']).next().unwrap_or("").to_owned())
                    });
                let file = file.unwrap_or_default();
                // One file has a name with an ending.
                let ending = last_part(&file).rsplit_once('.').map_or("", |(_, e)| e);
                let named = (1..=8).contains(&ending.len())
                    && ending.bytes().all(|b| b.is_ascii_alphanumeric());
                let one = match given
                    .name("resource_type")
                    .and_then(|r| r.as_str())
                    .as_deref()
                {
                    Some("file") => true,
                    Some("dir") => false,
                    _ => named && !self.project.sources.is_dir(&file),
                };
                if one {
                    let mime = given.name("content_type").and_then(|c| c.as_str());
                    let mime = mime.or_else(|| super::replies::mime_of(&file).map(str::to_owned));
                    let mime = mime.unwrap_or_else(|| "application/octet-stream".to_owned());
                    let body = if mime.starts_with("text/") {
                        string_schema()
                    } else {
                        serde_json::json!({"type": "string", "format": "binary"})
                    };
                    let made = super::replies::reply(Some(200), &mime, Some(Val::shaped(body)));
                    self.put_route(
                        router,
                        vec!["GET".to_owned()],
                        path,
                        made,
                        Some(given.table()),
                        place,
                        false,
                    );
                } else {
                    self.add_static(router, path, place);
                }
                self.registered(at);
                Val::Null
            }
            "blueprint" => {
                let prefix = given.name("url_prefix").filter(|p| !p.is_nothing());
                for child in given
                    .get(0, "blueprint")
                    .map(|b| b.items())
                    .unwrap_or_default()
                {
                    if let (Some(prefix), Some(inner)) = (&prefix, self.as_router(&child)) {
                        // Given here it takes the place of the blueprint's own.
                        inner.data.borrow_mut().prefix = self.path_text(prefix);
                    }
                    self.mount(router, Ok(String::new()), &child, Some(given.table()), at);
                }
                Val::Null
            }
            "append" | "insert" | "extend" => {
                for child in given.args.iter().flat_map(|a| a.items()) {
                    if self.as_router(&child).is_some() {
                        self.mount(router, self.group_gap(&child), &child, None, at);
                    }
                }
                Val::Null
            }
            "register_middleware" => {
                let on_response = given
                    .get(1, "attach_to")
                    .and_then(|a| a.as_str())
                    .as_deref()
                    == Some("response");
                if let (Some(one), false) = (given.args.first(), on_response) {
                    self.add_use(router, one.clone());
                }
                Val::Null
            }
            "copy" => {
                let mut options = router
                    .data
                    .borrow()
                    .options
                    .clone()
                    .map(|o| o.entries())
                    .unwrap_or_default();
                for (key, val) in &given.named {
                    crate::langs::script::value::put(&mut options, key, val.clone());
                }
                let prefix = match given.name("url_prefix") {
                    Some(prefix) => self.path_text(&prefix),
                    None => router.data.borrow().prefix.clone(),
                };
                let copy = self.new_router("sanic", false, prefix, Some(Val::map(options)), at);
                let entries = router.data.borrow().entries.clone();
                copy.data.borrow_mut().entries = entries;
                Val::Router(copy)
            }
            "add_websocket_route"
            | "ext"
            | "extend_app"
            | "prepare"
            | "run"
            | "register_listener" => {
                self.registered(at);
                Val::opaque(at)
            }
            _ => return None,
        })
    }

    fn bottle_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let first = given.get(0, "path");
        // @app.route without brackets
        if let (Some(target @ Val::Func(_)), true) =
            (&first, given.args.len() == 1 && given.named.is_empty())
        {
            if verb(name).is_some() || name == "route" {
                let waiting = self.pending(
                    router,
                    verb(name).map(|m| vec![m]),
                    Val::Nothing,
                    &Given::default(),
                    at,
                );
                self.settle(&waiting, target);
                return Some(target.clone());
            }
        }
        let methods = verb(name)
            .map(|m| vec![m])
            .or_else(|| given.get(1, "method").map(|m| method_list(&m)));
        Some(match name {
            "route" | "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => {
                let path = first.unwrap_or(Val::Nothing);
                match given.get(2, "callback") {
                    Some(handler) if !handler.is_nothing() => {
                        let methods = methods.or_else(|| Some(vec!["GET".to_owned()]));
                        self.add_handler(
                            router,
                            methods,
                            &path,
                            &handler,
                            Some(given.table()),
                            Self::place(at),
                        );
                        self.registered(at);
                        handler
                    }
                    _ => {
                        let methods = methods.or_else(|| Some(vec!["GET".to_owned()]));
                        self.pending(router, methods, path, given, at)
                    }
                }
            }
            "mount" => {
                let prefix = self.path_text(&given.get(0, "prefix").unwrap_or(Val::Nothing));
                let child = given.get(1, "app").unwrap_or(Val::Nothing);
                // Since 0.13 the routes move over when the prefix ends in "/";
                // before, and otherwise, the inner application answers alone.
                let moves = prefix.as_ref().is_ok_and(|p| p.ends_with('/'))
                    && given.args.len() + given.named.len() < 3
                    && !self.is_before("bottle", &[0, 13]);
                self.mount(router, prefix, &child, moves.then(moved), at);
                Val::Null
            }
            // app.add_route(Route(app, "/x", "GET", handler))
            "add_route" => {
                let route = given.args.first()?;
                let (_, args, named) = route.as_call()?;
                let made = Given {
                    args: args.get(1..)?.to_vec(),
                    named: named.to_vec(),
                };
                let part =
                    |i: usize, name: &str| made.name(name).or_else(|| made.args.get(i).cloned());
                let handler = part(2, "callback").unwrap_or(Val::Nothing);
                let methods = part(1, "method").map(|m| method_list(&m));
                let path = part(0, "rule").unwrap_or(Val::Nothing);
                self.add_handler(
                    router,
                    methods,
                    &path,
                    &handler,
                    Some(Val::map(made.named.clone())),
                    Self::place(at),
                );
                self.registered(at);
                Val::Null
            }
            "merge" => {
                let child = given.args.first().cloned().unwrap_or(Val::Nothing);
                // The routes of another application
                let child = child
                    .as_member()
                    .filter(|(_, n)| *n == "routes")
                    .map(|(of, _)| of.clone())
                    .unwrap_or(child);
                self.mount(router, Ok(String::new()), &child, Some(moved()), at);
                Val::Null
            }
            "add_hook" => {
                if given.text(0, "name").as_deref() == Some("before_request") {
                    if let Some(func) = given.args.get(1) {
                        self.add_use(router, func.clone());
                    }
                }
                Val::Null
            }
            "install" => {
                let mut list = router
                    .prop("%plugins")
                    .map(|l| l.items())
                    .unwrap_or_default();
                list.extend(given.args.first().map(|p| match p {
                    Val::Class(class) => self.instance(class, Given::default(), at),
                    other => other.clone(),
                }));
                router.set_prop("%plugins", Val::list(list));
                self.registered(at);
                Val::Null
            }
            "run" => {
                self.registered(at);
                Val::Null
            }
            _ => return None,
        })
    }

    /// with app: of Bottle makes the application the default one for a while.
    /// Gives the one from before.
    pub(super) fn default_pushed(&self, held: &[Val]) -> Option<Val> {
        let router = held
            .iter()
            .find_map(Val::as_router)
            .filter(|r| r.framework == "bottle" && r.is_app)?;
        let before = self
            .shared
            .borrow_mut()
            .insert("bottle:default".to_owned(), Val::Router(router));
        Some(before.unwrap_or(Val::Nothing))
    }

    pub(super) fn default_back(&self, before: Val) {
        let mut shared = self.shared.borrow_mut();
        if before.as_router().is_some() {
            shared.insert("bottle:default".to_owned(), before);
        } else {
            shared.remove("bottle:default");
        }
    }

    /// Functions of the bottle module work on its default application.
    fn bottle_function(&self, name: &str, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let known = matches!(
            name,
            "route"
                | "get"
                | "post"
                | "put"
                | "patch"
                | "delete"
                | "mount"
                | "error"
                | "hook"
                | "install"
                | "default_app"
                | "app"
                | "merge"
                | "app.push"
                | "default_app.push"
        );
        if !known {
            return None;
        }
        let kept = match name {
            // A new default application on top of the others
            "app.push" | "default_app.push" => given.args.first().cloned(),
            _ => self.shared.borrow().get("bottle:default").cloned(),
        };
        let router = match kept {
            Some(Val::Router(router)) => router,
            _ => {
                let router = self.new_router("bottle", true, Ok(String::new()), None, at);
                self.shared
                    .borrow_mut()
                    .insert("bottle:default".to_owned(), Val::Router(Rc::clone(&router)));
                router
            }
        };
        if name.ends_with(".push") {
            self.shared
                .borrow_mut()
                .insert("bottle:default".to_owned(), Val::Router(Rc::clone(&router)));
            return Some(Val::Router(router));
        }
        if matches!(name, "default_app" | "app") {
            return Some(Val::Router(router));
        }
        Some(self.router_call(&router, name, given.clone(), at))
    }

    // ----- Tornado -----

    fn tornado_app_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        Some(match name {
            "add_handlers" => {
                let list = given.get(1, "host_handlers").unwrap_or(Val::Nothing);
                let host = given.get(0, "host_pattern");
                self.tornado_rules(&self.tornado_hosted(router, host, at), &list, at);
                self.registered(at);
                Val::Null
            }
            "add_rules" => {
                let list = given.args.first().cloned().unwrap_or(Val::Nothing);
                self.tornado_rules(router, &list, at);
                self.registered(at);
                Val::Null
            }
            "listen" | "add_transform" => {
                self.registered(at);
                Val::Null
            }
            _ => return None,
        })
    }

    /// Rules for one host: a router of their own.
    fn tornado_hosted(
        &self,
        router: &Rc<Router>,
        host: Option<Val>,
        at: Option<&Nd>,
    ) -> Rc<Router> {
        let own = Val::map(vec![("host".to_owned(), host.unwrap_or(Val::Nothing))]);
        let inner = self.new_router("tornado", false, Ok(String::new()), Some(own), at);
        self.mount(
            router,
            Ok(String::new()),
            &Val::Router(Rc::clone(&inner)),
            None,
            at,
        );
        inner
    }

    fn tornado_rules(&self, router: &Rc<Router>, list: &Val, at: Option<&Nd>) {
        let place = Self::place(at);
        let Some(items) = self.known_items(list) else {
            self.look_at(
                &place.0,
                place.1,
                &written(list),
                "The list of routes could not be read.",
            );
            return;
        };
        let lines = at.map(tuple_lines).unwrap_or_default();
        for (i, item) in items.iter().enumerate() {
            let mut place = place.clone();
            if let (Some(line), true) = (lines.get(i), lines.len() == items.len()) {
                place.1 = *line;
            }
            if let Some(line) = item.entry("%line").and_then(|l| l.as_int()) {
                place.1 = u32::try_from(line).unwrap_or(place.1);
            }
            if let Some(kept) = self.line_of(item) {
                place = kept;
            }
            let named = item.entry("%named").unwrap_or(Val::Nothing);
            let parts = item.entry("%rule").unwrap_or_else(|| item.clone()).items();
            let mut pattern = parts
                .first()
                .cloned()
                .or_else(|| named.entry("pattern").or_else(|| named.entry("matcher")))
                .unwrap_or(Val::Nothing);
            let target = parts
                .get(1)
                .cloned()
                .or_else(|| named.entry("handler").or_else(|| named.entry("target")))
                .unwrap_or(Val::Nothing);
            let mut hosted = None;
            if let Some((_, word)) = called(&pattern) {
                let first = pattern.as_call().and_then(|(_, a, _)| a.first().cloned());
                if word == "HostMatches" {
                    hosted = Some(self.tornado_hosted(router, first.clone(), at));
                }
                pattern = match word.as_str() {
                    // Any path of a host
                    "HostMatches" | "AnyMatches" => Val::str(""),
                    _ => first.unwrap_or(Val::Nothing),
                };
            }
            let router = hosted.as_ref().unwrap_or(router);
            if matches!(target, Val::List(_)) {
                self.tornado_rules(router, &target, at);
                continue;
            }
            if self.as_router(&target).is_some() {
                self.mount(router, Ok(String::new()), &target, None, at);
                continue;
            }
            // Handlers by their dotted name
            let target = match &target {
                Val::Str(name) => self.dotted(name).unwrap_or(target),
                _ => target,
            };
            let init = parts
                .get(2)
                .cloned()
                .or_else(|| {
                    ["kwargs", "target_kwargs"]
                        .iter()
                        .find_map(|k| named.entry(k))
                })
                .unwrap_or(Val::Nothing);
            let library = target
                .ext_name()
                .map(|(p, n)| (p.to_owned(), last(&n).to_owned()));
            match library {
                Some((_, word)) if word == "StaticFileHandler" => {
                    self.put_route(
                        router,
                        vec!["GET".to_owned()],
                        self.path_text(&pattern),
                        static_files(),
                        None,
                        place,
                        false,
                    );
                    continue;
                }
                Some((_, word)) if word == "ErrorHandler" => {
                    let status = init.entry("status_code").and_then(|s| s.as_int());
                    let made = super::replies::reply(
                        status,
                        "text/html",
                        Some(Val::shaped(string_schema())),
                    );
                    self.put_route(
                        router,
                        vec!["ANY".to_owned()],
                        self.path_text(&pattern),
                        made,
                        None,
                        place,
                        false,
                    );
                    continue;
                }
                Some((_, word)) if word == "FallbackHandler" => {
                    if let Some(raw) = init.entry("fallback").and_then(|f| self.raw_app(&f)) {
                        self.put_route(
                            router,
                            vec!["ANY".to_owned()],
                            self.path_text(&pattern),
                            raw,
                            None,
                            place,
                            false,
                        );
                        continue;
                    }
                    // FallbackHandler, dict(fallback=WSGIContainer(app))
                    let whole = self.path_text(&pattern).map(|p| match p.split_once('(') {
                        Some((start, _)) => start.trim_end_matches('/').to_owned(),
                        None => p.trim_end_matches(".*").trim_end_matches('/').to_owned(),
                    });
                    self.mount(
                        router,
                        whole,
                        &init.entry("fallback").unwrap_or(Val::Nothing),
                        None,
                        at,
                    );
                    continue;
                }
                Some((_, word)) if word == "RedirectHandler" => {
                    let lasting = init.entry("permanent").and_then(|p| p.as_bool()) != Some(false);
                    let made =
                        super::replies::reply(Some(if lasting { 301 } else { 302 }), "", None);
                    self.put_route(
                        router,
                        vec!["GET".to_owned()],
                        self.path_text(&pattern),
                        made,
                        None,
                        place,
                        false,
                    );
                    continue;
                }
                _ => {}
            }
            // Rule(PathMatches("/old"), WSGIContainer(app))
            if let Some(raw) = self.raw_app(&target) {
                self.put_route(
                    router,
                    vec!["ANY".to_owned()],
                    self.path_text(&pattern),
                    raw,
                    None,
                    place,
                    false,
                );
                continue;
            }
            let class = self.class_of(&target);
            let below = |name: &str| {
                class
                    .as_ref()
                    .is_some_and(|c| c.outside_bases().iter().any(|(_, n)| last(n) == name))
            };
            let own = class
                .as_ref()
                .is_some_and(|c| VERBS.iter().any(|v| c.find_method(v).is_some()));
            if below("StaticFileHandler") && !own {
                self.put_route(
                    router,
                    vec!["GET".to_owned()],
                    self.path_text(&pattern),
                    static_files(),
                    None,
                    place,
                    false,
                );
                continue;
            }
            if below("WebSocketHandler") {
                self.collect(
                    "%sockets",
                    Val::list(vec![
                        target,
                        Val::str(&place.0),
                        Val::Int(i64::from(place.1)),
                    ]),
                );
                continue;
            }
            let methods = class.map(|c| self.verbs_of(&c)).unwrap_or_default();
            if methods.is_empty() {
                let text = self.path_text(&pattern).unwrap_or_else(|e| e);
                self.look_at(
                    &place.0,
                    place.1,
                    &format!("{text} {}", written(&target)),
                    "The handler of this route could not be followed.",
                );
                continue;
            }
            let methods = methods.into_iter().map(|(m, _)| m).collect();
            let options = Val::map(vec![("%init".to_owned(), init)]);
            self.put_route(
                router,
                methods,
                self.path_text(&pattern),
                target,
                Some(options),
                place,
                false,
            );
        }
        self.registered(at);
    }

    /// Something of the repository by its dotted name.
    pub fn dotted(&self, name: &str) -> Option<Val> {
        if let Some((module, item)) = name.rsplit_once('.') {
            if let Target::File(rel) = self.project.resolve(module, 0, "") {
                let id = self.load(&rel)?.id;
                if let Some(val) = self.module_name(id, item) {
                    return Some(val);
                }
            }
        }
        match self.project.resolve(name, 0, "") {
            Target::File(rel) => Some(Val::Module(self.load(&rel)?.id)),
            _ => self.by_ending(name),
        }
    }

    /// A module whose package root is not the root of the repository.
    fn by_ending(&self, name: &str) -> Option<Val> {
        let (module, item) = name.rsplit_once('.').unwrap_or((name, ""));
        let whole = format!("/{}.py", name.replace('.', "/"));
        let package = format!("/{}/__init__.py", name.replace('.', "/"));
        let part = format!("/{}.py", module.replace('.', "/"));
        let find = |end: &str| {
            self.project
                .sources
                .texts
                .keys()
                .find(|p| p.ends_with(end))
                .cloned()
        };
        if let Some(rel) = find(&whole).or_else(|| find(&package)) {
            return Some(Val::Module(self.load(&rel)?.id));
        }
        if item.is_empty() || module == name {
            return None;
        }
        let id = self.load(&find(&part)?)?.id;
        self.module_name(id, item)
    }

    // ----- Litestar -----

    pub fn litestar_add(&self, router: &Rc<Router>, val: &Val, at: Option<&Nd>) {
        match val {
            Val::Func(func) => {
                if !self.litestar_routes(router, func, None) {
                    let place = (func.nd.f.rel.clone(), func.nd.line());
                    self.look_at(
                        &place.0,
                        place.1,
                        &func.name,
                        "The route of this handler could not be read.",
                    );
                }
            }
            Val::Class(class) => {
                let prefix = class.find_fixed("path").unwrap_or(Val::Nothing);
                let child = self.new_router(
                    "litestar",
                    false,
                    self.path_text(&prefix),
                    None,
                    Some(&class.nd),
                );
                child.set_prop("%class", val.clone());
                let mut seen: Vec<String> = Vec::new();
                for near in class.line_up() {
                    let methods = near.methods.borrow().clone();
                    for (name, func) in methods {
                        if !seen.contains(&name) {
                            self.litestar_routes(&child, &func, Some(class));
                            seen.push(name);
                        }
                    }
                }
                self.mount(router, Ok(String::new()), &Val::Router(child), None, at);
            }
            Val::Module(_) | Val::Nothing | Val::Null => {}
            Val::Router(_) | Val::Inst(_) => self.mount(router, Ok(String::new()), val, None, at),
            _ => {
                let (file, line) = Self::place(at);
                self.look_at(
                    &file,
                    line,
                    &written(val),
                    "A route handler in this list could not be followed.",
                );
            }
        }
    }

    fn litestar_routes(
        &self,
        router: &Rc<Router>,
        func: &Rc<Func>,
        class: Option<&Rc<Class>>,
    ) -> bool {
        let mut found = false;
        for (dec, line) in &func.decorators {
            let Some((pkg, word)) = called(dec) else {
                continue;
            };
            if !matches!(pkg.as_str(), "litestar" | "starlite") {
                continue;
            }
            let Some((_, args, named)) = dec.as_call() else {
                continue;
            };
            let given = Given {
                args: args.to_vec(),
                named: named.to_vec(),
            };
            let methods = match word.as_str() {
                "route" | "HTTPRouteHandler" => given
                    .name("http_method")
                    .map(|m| method_list(&m))
                    .unwrap_or_default(),
                "websocket" | "websocket_listener" | "websocket_stream" => {
                    found = true;
                    continue;
                }
                "asgi" => vec!["ANY".to_owned()],
                other => match verb(other) {
                    Some(method) => vec![method],
                    None => continue,
                },
            };
            found = true;
            let handler = match class {
                Some(class) => super::interp::bound(func, &self.stand_in(class)),
                None => Val::Func(Rc::clone(func)),
            };
            let path = given
                .get(0, "path")
                .filter(|p| !p.is_nothing())
                .unwrap_or_else(|| Val::str("/"));
            let place = (func.nd.f.rel.clone(), *line);
            let mut options = given.table().entries();
            crate::langs::script::value::put(&mut options, "path", path.clone());
            let options = Val::map(options);
            if given.flag("is_mount") == Some(true) {
                let path = self
                    .path_text(&path)
                    .map(|p| format!("{}/{{path}}", p.trim_end_matches('/')));
                self.put_route(router, methods, path, handler, Some(options), place, false);
            } else {
                self.add_handler(router, Some(methods), &path, &handler, Some(options), place);
            }
        }
        found
    }

    // ----- Django Ninja -----

    fn ninja_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let mut given = given.clone();
        if router.prop("%paged").is_some() {
            given.named.push(("%paged".to_owned(), Val::Bool(true)));
        }
        let given = &given;
        if let Some(method) = verb(name) {
            let path = fronted(given.get(0, "path").unwrap_or(Val::Nothing));
            return Some(self.pending(router, Some(vec![method]), path, given, at));
        }
        Some(match name {
            "api_operation" | "add_api_operation" => {
                let (methods, path) = if name == "api_operation" {
                    (given.get(0, "methods"), given.get(1, "path"))
                } else {
                    (given.get(1, "methods"), given.get(0, "path"))
                };
                let methods = methods.map(|m| method_list(&m)).unwrap_or_default();
                let path = fronted(path.unwrap_or(Val::Nothing));
                if name == "api_operation" {
                    return Some(self.pending(router, Some(methods), path, given, at));
                }
                let handler = given.get(2, "view_func").unwrap_or(Val::Nothing);
                self.add_handler(
                    router,
                    Some(methods),
                    &path,
                    &handler,
                    Some(given.table()),
                    Self::place(at),
                );
                self.registered(at);
                Val::Null
            }
            "add_router" => {
                let prefix =
                    self.path_text(&fronted(given.get(0, "prefix").unwrap_or(Val::Nothing)));
                let child = given.get(1, "router").unwrap_or(Val::Nothing);
                let child = match &child {
                    Val::Str(name) => self.dotted(name).unwrap_or(child),
                    _ => child,
                };
                self.mount(router, prefix, &child, Some(given.table()), at);
                Val::Null
            }
            "register_controllers" => {
                for one in given.args.iter().flat_map(|a| a.items()) {
                    self.ninja_controller(router, &one, at);
                }
                Val::Null
            }
            "create_response" => super::replies::reply(
                given.name("status").and_then(|s| s.as_int()),
                "application/json",
                given.args.get(1).cloned(),
            ),
            _ => return None,
        })
    }

    /// Controllers of django-ninja-extra.
    fn ninja_controller(&self, router: &Rc<Router>, val: &Val, at: Option<&Nd>) {
        let Val::Class(class) = val else {
            let (file, line) = Self::place(at);
            self.look_at(
                &file,
                line,
                &written(val),
                "This controller could not be followed.",
            );
            return;
        };
        let mut options = None;
        for (dec, _) in &class.decorators {
            if called(dec).is_some_and(|(_, n)| n == "api_controller") {
                if let Some((_, args, named)) = dec.as_call() {
                    options = Some(Given {
                        args: args.to_vec(),
                        named: named.to_vec(),
                    });
                }
            }
        }
        let options = options.unwrap_or_default();
        let prefix = self.path_text(&fronted(
            options.get(0, "prefix_or_class").unwrap_or(Val::Nothing),
        ));
        let child = self.new_router(
            "django-ninja",
            false,
            Ok(String::new()),
            Some(options.table()),
            Some(&class.nd),
        );
        for near in class.line_up() {
            let methods = near.methods.borrow().clone();
            for (_, func) in methods {
                for (dec, line) in &func.decorators {
                    let Some((_, args, named)) = dec.as_call() else {
                        continue;
                    };
                    let word = called(dec).map(|(_, n)| n).unwrap_or_default();
                    let given = Given {
                        args: args.to_vec(),
                        named: named.to_vec(),
                    };
                    let (methods, path) = match verb(word.trim_start_matches("http_")) {
                        Some(method) => (vec![method], given.get(0, "path")),
                        None if matches!(word.as_str(), "http_generic" | "generic") => (
                            given
                                .name("methods")
                                .map(|m| method_list(&m))
                                .unwrap_or_default(),
                            given.get(0, "path"),
                        ),
                        None => continue,
                    };
                    let handler = super::interp::bound(&func, &self.stand_in(class));
                    let place = (func.nd.f.rel.clone(), *line);
                    let path = fronted(path.unwrap_or_else(|| Val::str("")));
                    self.add_handler(
                        &child,
                        Some(methods),
                        &path,
                        &handler,
                        Some(given.table()),
                        place,
                    );
                }
            }
        }
        self.mount(router, prefix, &Val::Router(child), None, at);
    }

    // ----- Attributes -----

    pub fn router_get(&self, router: &Rc<Router>, name: &str, at: Option<&Nd>) -> Val {
        if let Some(val) = router.prop(name) {
            return val;
        }
        let own = Val::Router(Rc::clone(router));
        if HOOKS.contains(&name) && !self.following() {
            return Val::map(vec![
                ("%hook".to_owned(), Val::str(name)),
                ("%router".to_owned(), own),
            ]);
        }
        if EVENTS.contains(&name) && !self.following() {
            let mut made = vec![("%event".to_owned(), Val::Bool(true))];
            if is_start(name) {
                made.push(("%starts".to_owned(), own));
            }
            return Val::map(made);
        }
        match (router.framework, name) {
            ("aiohttp" | "fastapi" | "starlette" | "sanic", "router") => own,
            ("drf" | "django-ninja", "urls") => own,
            ("flask-restx", "payload") => {
                self.note(|r| r.body_whole = true);
                Val::http(Http::Body)
            }
            ("bottle" | "sanic", "request") => Val::http(Http::Request(router.framework)),
            ("aiohttp", "middlewares") => {
                let list = Val::list(Vec::new());
                router.set_prop("middlewares", list.clone());
                list
            }
            ("flask" | "apiflask", "response_class") => Val::ext("flask", &["Response"]),
            // The folder of the package that made the application.
            ("flask" | "apiflask", "root_path") => {
                Val::str(format!("/{}", crate::langs::script::dir_of(&router.file)))
            }
            // app.view_functions["name"] = view
            ("flask" | "apiflask", "view_functions") => {
                let open = super::interp::open_map(Vec::new());
                router.set_prop(name, open.clone());
                open
            }
            ("flask" | "apiflask", "url_map") | ("falcon", "router_options") => {
                let own = vec![("converters".to_owned(), super::interp::open_map(Vec::new()))];
                let open = super::interp::open_map(own);
                router.set_prop(name, open.clone());
                open
            }
            ("pyramid", "registry") => self.pyramid_registry(router),
            ("pyramid", "route_prefix") => router.prop("%prefix").unwrap_or(Val::Null),
            (_, "config" | "state" | "ctx" | "extensions" | "settings") => {
                let mark = (name == "config").then(|| (CONFIG.to_owned(), Val::Bool(true)));
                let open = super::interp::open_map(mark.into_iter().collect());
                router.set_prop(name, open.clone());
                open
            }
            ("flask" | "flask-smorest" | "apiflask", "url_prefix") if !router.is_app => {
                router.option("url_prefix").unwrap_or(Val::Null)
            }
            (_, "prefix" | "url_prefix") => router
                .data
                .borrow()
                .prefix
                .clone()
                .map_or_else(|_| Val::opaque(at), Val::str),
            _ => Val::member(own, name, at),
        }
    }

    /// for route in app.routes of Bottle: what is registered so far.
    pub(super) fn bottle_routes(&self, val: &Val) -> Option<Vec<Val>> {
        let (of, _) = val.as_member().filter(|(_, name)| *name == "routes")?;
        let router = self.as_router(of).filter(|r| r.framework == "bottle")?;
        let mut out = Vec::new();
        for flat in flatten(&router, &super::ops::rules_of("bottle")) {
            let path = flat.path.map_or_else(|_| Val::opaque(None), Val::str);
            for method in &flat.route.methods {
                out.push(Val::map(vec![
                    ("%row".to_owned(), Val::Bool(true)),
                    ("rule".to_owned(), path.clone()),
                    ("method".to_owned(), Val::str(method)),
                    (
                        "callback".to_owned(),
                        flat.route.handlers.last().cloned().unwrap_or(Val::Nothing),
                    ),
                    ("name".to_owned(), Val::Null),
                ]));
            }
        }
        Some(out)
    }

    /// A router of FastAPI puts its prefix into a route when the route is added.
    /// Those from before keep the old one when the prefix is taken away.
    fn keep_prefix(&self, router: &Rc<Router>) {
        let (prefix, entries) = {
            let mut data = router.data.borrow_mut();
            (data.prefix.clone(), std::mem::take(&mut data.entries))
        };
        if entries.is_empty() {
            return;
        }
        let inner = self.new_router(router.framework, false, prefix, None, None);
        inner.data.borrow_mut().entries = entries;
        self.mount(router, Ok(String::new()), &Val::Router(inner), None, None);
    }

    pub fn router_set(&self, router: &Rc<Router>, name: &str, val: Val) {
        match name {
            "prefix" if router.framework == "fastapi" && val.as_str().as_deref() == Some("") => {
                self.keep_prefix(router);
                router.data.borrow_mut().prefix = Ok(String::new());
            }
            "prefix" | "url_prefix" if router.framework != "flask" => {
                router.data.borrow_mut().prefix = self.path_text(&val);
            }
            // Pyramid puts it in front of what is added from now on.
            "route_prefix" if router.framework == "pyramid" => router.set_prop("%prefix", val),
            _ => router.set_prop(name, val),
        }
    }

    /// urlpatterns += router.urls and the like: a list of its own is made.
    pub fn router_grow(&self, router: &Rc<Router>, more: &Val, at: &Nd) {
        for one in more.items() {
            self.add_url(router, &one, at, &[]);
        }
    }

    // ----- Calls on objects of libraries -----

    pub fn member_call(&self, of: &Val, name: &str, given: &Given, at: Option<&Nd>) -> Option<Val> {
        if let Some(val) = self.row_call(name, given) {
            return Some(val);
        }
        let pkg = of.origin().map(|(p, _)| p.to_owned());
        match (pkg.as_deref(), name) {
            // match.group(1)
            (Some("re"), "group") => Some(Val::shaped(string_schema())),
            (Some("re"), "groups" | "findall" | "split") => {
                Some(Val::list(vec![Val::shaped(string_schema())]))
            }
            (Some("re"), "sub") => Some(Val::shaped(string_schema())),
            // app.response_class(rows(), mimetype="text/csv") of Flask
            (Some("flask" | "apiflask"), "response_class") => {
                self.response_call("flask", "Response", given)
            }
            (_, "TemplateResponse" | "render_template" | "render_to_response") => {
                let made = super::replies::reply(
                    given.name("status_code").and_then(|s| s.as_int()),
                    "text/html",
                    Some(Val::shaped(crate::langs::script::record::string_schema())),
                );
                Some(made)
            }
            // app.router.register_pattern(word, cast, pattern) of Sanic and
            // app.router.add_filter(word, function) of Bottle
            (_, "register_pattern" | "add_filter")
                if of
                    .as_member()
                    .is_some_and(|(o, n)| n == "router" && o.as_router().is_some()) =>
            {
                self.told_converter(name, given)
            }
            (Some("webargs"), "parse") => {
                let schema = given.args.first().cloned().unwrap_or(Val::Nothing);
                Some(self.webargs(&schema, given))
            }
            (Some("rest_framework"), "get_paginated_response") => {
                Some(self.paged(&given.args.first().cloned().unwrap_or(Val::Nothing)))
            }
            (Some("rest_framework"), "paginate_queryset") => given.args.first().cloned(),
            // cors.add(app.router.add_resource('/a')) gives back what it got.
            (Some("aiohttp_cors"), "add") => given.args.first().cloned(),
            (Some("sanic"), "group") => self.framework_call("sanic", "Blueprint.group", given, at),
            _ => None,
        }
    }
}

/// The prefix of a group of Sanic, which is joined with others by slashes.
fn slashed(prefix: PathText) -> PathText {
    prefix.map(|p| match p.trim_matches('/') {
        "" => String::new(),
        inner => format!("/{inner}"),
    })
}

/// Django Ninja puts a slash between the parts of a path; doubled ones are
/// removed from the whole path later.
fn fronted(path: Val) -> Val {
    match path.as_str() {
        Some(text) if !text.is_empty() && !text.starts_with('/') => Val::str(format!("/{text}")),
        _ => path,
    }
}

/// Method names from a list, a set, a text or an enumeration.
pub(super) fn method_list(val: &Val) -> Vec<String> {
    let mut out = Vec::new();
    for one in val.items() {
        let text = match &one {
            Val::Map(_) => {
                for (key, _) in one.entries() {
                    out.push(key.to_uppercase());
                }
                continue;
            }
            Val::Str(text) => text.to_string(),
            Val::Inst(_) => match one.entry("value").and_then(|v| v.as_str()) {
                Some(text) => text,
                None => continue,
            },
            other => match other.ext_name() {
                Some((_, name)) => last(&name).to_owned(),
                None => continue,
            },
        };
        for word in text.split([',', ' ']).filter(|w| !w.is_empty()) {
            out.push(if word == "*" {
                "ANY".to_owned()
            } else {
                word.to_uppercase()
            });
        }
    }
    let mut seen = Vec::new();
    out.retain(|m| {
        let first = !seen.contains(m);
        seen.push(m.clone());
        first
    });
    out
}

fn last_part(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Lines of the entries of the list written in a call.
fn tuple_lines(nd: &Nd) -> Vec<u32> {
    let Some(args) = nd.field("arguments") else {
        return Vec::new();
    };
    for arg in args.kids() {
        let list = if arg.is("keyword_argument") {
            arg.field("value")
        } else {
            Some(arg)
        };
        if let Some(list) = list.filter(|l| l.is("list")) {
            return list.kids().iter().map(Nd::line).collect();
        }
    }
    Vec::new()
}

/// Routes that became those of the application around them.
fn moved() -> Val {
    Val::map(vec![("%moved".to_owned(), Val::Bool(true))])
}
