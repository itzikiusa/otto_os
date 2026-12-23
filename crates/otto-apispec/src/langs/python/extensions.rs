//! Libraries that bring routes of their own: the routers of FastAPI Users and
//! of fastapi-crudrouter, the versions of fastapi-versioning and the views of
//! Flask-Classful.

use std::rc::Rc;

use super::interp::{bound, Given, Py};
use crate::ast::Nd;
use crate::langs::script::graph::{Entry, Router};
use crate::langs::script::value::{Class, Val};
use crate::model::Op;

/// The routes of FastAPI Users, as its documentation lists them.
fn user_routes(maker: &str) -> &'static [(&'static str, &'static str)] {
    match maker {
        "get_auth_router" => &[("POST", "/login"), ("POST", "/logout")],
        "get_register_router" => &[("POST", "/register")],
        "get_reset_password_router" => &[("POST", "/forgot-password"), ("POST", "/reset-password")],
        "get_verify_router" => &[("POST", "/request-verify-token"), ("POST", "/verify")],
        "get_users_router" => &[
            ("GET", "/me"),
            ("PATCH", "/me"),
            ("GET", "/{id}"),
            ("PATCH", "/{id}"),
            ("DELETE", "/{id}"),
        ],
        "get_oauth_router" | "get_oauth_associate_router" => {
            &[("GET", "/authorize"), ("GET", "/callback")]
        }
        _ => &[],
    }
}

/// The routes a router of fastapi-crudrouter has, with the word that leaves
/// one out.
const CRUD_ROUTES: &[(&str, &str, &str)] = &[
    ("GET", "", "get_all_route"),
    ("POST", "", "create_route"),
    ("DELETE", "", "delete_all_route"),
    ("GET", "/{item_id}", "get_one_route"),
    ("PUT", "/{item_id}", "update_route"),
    ("DELETE", "/{item_id}", "delete_one_route"),
];

/// Libraries that add routes to the application they are given. What they add
/// is not read, and the person has to know.
fn brings_routes(pkg: &str, word: &str) -> bool {
    matches!(
        (pkg, word),
        ("flask_security", "Security")
            | ("flask_user", "UserManager")
            | ("flask_appbuilder", "AppBuilder")
            | ("flask_admin" | "sqladmin" | "starlette_admin", "Admin")
            | ("flask_monitoringdashboard", "bind")
            | ("aiohttp_admin", "setup")
            | ("dash", "Dash")
            | ("nicegui", "run_with")
            | ("gradio", "mount_gradio_app")
            | ("connexion", "App" | "FlaskApp" | "AsyncApp")
    )
}

/// (1, 0) of a decorator @version(1, 0), or of the default
fn version_of(args: &[Val]) -> Option<(i64, i64)> {
    Some((
        args.first()?.as_int()?,
        args.get(1).and_then(Val::as_int).unwrap_or(0),
    ))
}

/// The methods of an application of a library that has one address only.
pub(super) fn one_address(app: &Val) -> Option<Vec<String>> {
    let (of, _, _) = app.as_call()?;
    let (pkg, name) = of.ext_name()?;
    let word = name.rsplit('.').next().unwrap_or(&name).to_owned();
    let pkg = pkg.split('.').next().unwrap_or(pkg);
    let methods: &[&str] = match (pkg, word.as_str()) {
        ("prometheus_client", "make_asgi_app" | "make_wsgi_app") => &["GET"],
        (
            "ariadne" | "strawberry" | "graphene" | "starlette_graphene3" | "starlette",
            "GraphQL" | "GraphQLApp",
        ) => &["GET", "POST"],
        _ => return None,
    };
    Some(methods.iter().map(|m| (*m).to_owned()).collect())
}

/// The methods of GraphQLView.as_view(...) of the libraries for Flask.
pub(super) fn view_methods(view: &Val) -> Option<Vec<String>> {
    let (pkg, name) = view.origin()?;
    let ours = pkg.contains("graphql") || pkg.starts_with("strawberry");
    let named = name.split('.').any(|part| part.ends_with("GraphQLView"))
        || view.words().contains("GraphQLView");
    (ours && named).then(|| vec!["GET".to_owned(), "POST".to_owned()])
}

impl Py {
    /// SQLAlchemyCRUDRouter(schema=Shop, prefix='shops') and the others
    pub(super) fn crud_router(&self, given: &Given, at: Option<&Nd>) -> Val {
        let schema = match given.get(0, "schema") {
            Some(Val::Class(class)) => class.name.clone(),
            _ => String::new(),
        };
        let own = given
            .name("prefix")
            .and_then(|p| p.as_str())
            .filter(|p| !p.is_empty());
        let prefix = own.unwrap_or(schema).to_lowercase();
        let path = if prefix.is_empty() {
            Err("prefix".to_owned())
        } else {
            Ok(format!("/{}", prefix.trim_matches('/')))
        };
        let router = self.new_router("fastapi", false, path, Some(given.table()), at);
        for (method, path, word) in CRUD_ROUTES {
            if given.name(word).and_then(|v| v.as_bool()) == Some(false) {
                continue;
            }
            let methods = vec![(*method).to_owned()];
            let place = Self::place(at);
            self.put_route(
                &router,
                methods,
                Ok((*path).to_owned()),
                Val::opaque(at),
                None,
                place,
                false,
            );
        }
        Val::Router(router)
    }

    /// VersionedFastAPI(app, prefix_format='/v{major}'): every version has the
    /// routes of its own and those of the versions before it.
    pub(super) fn with_versions(&self, given: &Given) -> Option<Val> {
        let app = given.get(0, "app")?.as_router()?;
        app.set_prop("%versions", given.table());
        Some(Val::Router(app))
    }

    /// The operations of an application whose routes are given out by version.
    pub(super) fn by_versions(&self, router: &Rc<Router>, ops: Vec<Op>) -> Vec<Op> {
        let Some(options) = router.prop("%versions") else {
            return ops;
        };
        let default = options
            .entry("default_version")
            .and_then(|v| version_of(&v.items()))
            .unwrap_or((1, 0));
        let mut known: Vec<(String, u32, (i64, i64))> = Vec::new();
        for one in self.routers.borrow().iter() {
            for entry in &one.data.borrow().entries {
                let Entry::Route(route) = entry else { continue };
                let Some(Val::Func(func)) = route.handlers.last() else {
                    continue;
                };
                let stated = func.decorators.iter().find_map(|(mark, _)| {
                    let (of, args, _) = mark.as_call()?;
                    let ours = of.ext_name().is_some_and(|(pkg, n)| {
                        pkg == "fastapi_versioning" && n.ends_with("version")
                    });
                    ours.then(|| version_of(args))?
                });
                if let Some(version) = stated {
                    known.push((route.file.clone(), route.line, version));
                }
            }
        }
        let version = |op: &Op| {
            let stated = known
                .iter()
                .find(|(file, line, _)| *file == op.file && *line == op.line);
            stated.map_or(default, |(_, _, v)| *v)
        };
        let mut all: Vec<(i64, i64)> = ops.iter().map(version).collect();
        all.sort_unstable();
        all.dedup();
        let format = options
            .entry("prefix_format")
            .and_then(|f| f.as_str())
            .unwrap_or_else(|| "/v{major}_{minor}".to_owned());
        let mut out = Vec::new();
        for (major, minor) in &all {
            let prefix = format
                .replace("{major}", &major.to_string())
                .replace("{minor}", &minor.to_string());
            // The newest route for a path takes the place of the older one.
            let mut here: Vec<Op> = Vec::new();
            for step in all.iter().filter(|v| **v <= (*major, *minor)) {
                for op in ops.iter().filter(|op| version(op) == *step) {
                    here.retain(|o| o.path != op.path || o.method != op.method);
                    here.push(op.clone());
                }
            }
            for mut op in here {
                op.path = format!("{prefix}{}", op.path);
                op.operation_id = None;
                out.push(op);
            }
        }
        out
    }

    /// Security(app, users): the routes come from the library.
    pub(super) fn unread_extension(&self, pkg: &str, word: &str, at: Option<&Nd>) {
        if self.following() || !brings_routes(pkg, word) {
            return;
        }
        if let Some(nd) = at {
            self.look(
                nd,
                "This library adds routes of its own, which are not listed.",
            );
        }
    }

    /// A call on an object or a class of such a library.
    pub(super) fn extension_call(
        &self,
        of: &Val,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        if let Val::Class(class) = of {
            return (name == "register" && self.classful(class)).then(|| {
                self.register_view(class, given, at);
                Val::Null
            });
        }
        // auth.on_app_init(config) of a login of Litestar
        if name == "on_app_init" && !self.following() {
            let config = given.args.first()?;
            let app = config.as_router().filter(|r| r.framework == "litestar")?;
            self.litestar_grow(&app, name, &[Val::member(of.clone(), name, at)]);
            return Some(config.clone());
        }
        if self.following() {
            return None;
        }
        let library = of.origin()?.0.to_owned();
        // Instrumentator().instrument(app).expose(app)
        if library == "prometheus_fastapi_instrumentator" && name == "expose" {
            let app = given.get(0, "app")?.as_router()?;
            let path = given.name("endpoint").and_then(|p| p.as_str());
            self.numbers_page(&app, path.unwrap_or_else(|| "/metrics".to_owned()), at);
            return Some(of.clone());
        }
        // metrics = PrometheusMetrics.for_app_factory(); metrics.init_app(app)
        if library == "prometheus_flask_exporter" && name == "init_app" {
            let own = of.as_call().map(|(_, args, named)| Given {
                args: args.to_vec(),
                named: named.to_vec(),
            });
            self.flask_numbers(given, own.as_ref().unwrap_or(given), at);
            return Some(Val::Null);
        }
        if library != "fastapi_users" {
            return None;
        }
        let routes = user_routes(name);
        if routes.is_empty() {
            return None;
        }
        let router = self.new_router("fastapi", false, Ok(String::new()), None, at);
        for (method, path) in routes {
            let place = Self::place(at);
            let methods = vec![(*method).to_owned()];
            self.put_route(
                &router,
                methods,
                Ok((*path).to_owned()),
                Val::opaque(at),
                None,
                place,
                false,
            );
        }
        Some(Val::Router(router))
    }

    /// GET of a page with the numbers of an application.
    fn numbers_page(&self, app: &Rc<Router>, path: String, at: Option<&Nd>) {
        self.put_route(
            app,
            vec!["GET".to_owned()],
            Ok(path),
            Val::opaque(at),
            None,
            Self::place(at),
            false,
        );
        self.registered(at);
    }

    /// PrometheusMetrics(app, path='/metrics'); path=None leaves the page out.
    pub(super) fn flask_numbers(&self, given: &Given, options: &Given, at: Option<&Nd>) {
        let app = given
            .args
            .iter()
            .find_map(|a| a.as_router())
            .or_else(|| given.name("app")?.as_router());
        let path = match options.name("path").or_else(|| {
            options
                .args
                .get(1)
                .cloned()
                .filter(|p| p.as_str().is_some())
        }) {
            Some(Val::Null) => return,
            Some(path) => path.as_str(),
            None => None,
        };
        if let Some(app) = app {
            self.numbers_page(&app, path.unwrap_or_else(|| "/metrics".to_owned()), at);
        }
    }

    /// GraphQLRouter(schema, path='/', prefix='/graphql') of Strawberry
    pub(super) fn graphql_router(&self, given: &Given, at: Option<&Nd>) -> Val {
        let prefix = given
            .name("prefix")
            .map_or_else(|| Ok(String::new()), |p| self.path_text(&p));
        let router = self.new_router("fastapi", false, prefix, Some(given.table()), at);
        let path = given
            .name("path")
            .and_then(|p| p.as_str())
            .filter(|p| p != "/")
            .unwrap_or_default();
        for method in ["GET", "POST"] {
            self.put_route(
                &router,
                vec![method.to_owned()],
                Ok(path.clone()),
                Val::opaque(at),
                None,
                Self::place(at),
                false,
            );
        }
        Val::Router(router)
    }

    fn classful(&self, class: &Rc<Class>) -> bool {
        !self.following()
            && class.outside_bases().iter().any(|(pkg, base)| {
                matches!(pkg.as_str(), "flask_classful" | "flask_classy")
                    && base.ends_with("FlaskView")
            })
    }

    /// QuotesView.register(app, route_base='/quotes')
    fn register_view(&self, class: &Rc<Class>, given: &Given, at: Option<&Nd>) {
        let Some(app) = given.get(0, "app").and_then(|a| self.as_router(&a)) else {
            return;
        };
        self.registered(at);
        let text = |name: &str| {
            given
                .name(name)
                .or_else(|| class.find_fixed(name))
                .and_then(|v| v.as_str())
        };
        let own = class
            .name
            .strip_suffix("View")
            .unwrap_or(&class.name)
            .to_lowercase();
        let base = text("route_base").unwrap_or(own);
        let parts = [text("route_prefix").unwrap_or_default(), base];
        let base: String = parts
            .iter()
            .map(|p| p.trim_matches('/'))
            .filter(|p| !p.is_empty())
            .map(|p| format!("/{p}"))
            .collect();
        let mut seen: Vec<String> = Vec::new();
        for near in class.line_up() {
            for (name, func) in near.methods.borrow().iter() {
                let hidden = name.starts_with('_')
                    || matches!(name.as_str(), "before_request" | "after_request");
                if hidden
                    || name.starts_with("before_")
                    || name.starts_with("after_")
                    || seen.contains(name)
                {
                    continue;
                }
                seen.push(name.clone());
                let handler = bound(func, &Val::Class(Rc::clone(class)));
                let put = |methods: Vec<String>, path: String, line: u32| {
                    let place = (func.nd.f.rel.clone(), line);
                    self.put_route(&app, methods, Ok(path), handler.clone(), None, place, false);
                };
                let mut stated = false;
                for (dec, line) in &func.decorators {
                    let Some((of, args, named)) = dec.as_call() else {
                        continue;
                    };
                    let ours = of.ext_name().is_some_and(|(pkg, n)| {
                        matches!(pkg, "flask_classful" | "flask_classy") && n.ends_with("route")
                    });
                    let Some(path) = args.first().and_then(Val::as_str).filter(|_| ours) else {
                        continue;
                    };
                    let methods = named
                        .iter()
                        .find(|(k, _)| k == "methods")
                        .map(|(_, v)| v.items());
                    let methods = methods
                        .unwrap_or_default()
                        .iter()
                        .filter_map(Val::as_str)
                        .collect::<Vec<_>>();
                    stated = true;
                    let methods = if methods.is_empty() {
                        vec!["GET".to_owned()]
                    } else {
                        methods
                    };
                    put(
                        methods,
                        format!("{base}/{}", path.trim_start_matches('/')),
                        *line,
                    );
                }
                if stated {
                    continue;
                }
                let params: String = self
                    .params_of(&func.nd)
                    .iter()
                    .filter(|p| p.name != "self" && p.default.is_none())
                    .map(|p| format!("<{}>", p.name))
                    .collect::<Vec<_>>()
                    .join("/");
                let method = match name.as_str() {
                    "index" | "get" => "GET",
                    "post" => "POST",
                    "put" => "PUT",
                    "patch" => "PATCH",
                    "delete" => "DELETE",
                    _ => "",
                };
                let path = match (method.is_empty(), params.is_empty()) {
                    (false, _) => format!("{base}/{params}"),
                    (true, true) => format!("{base}/{name}/"),
                    (true, false) => format!("{base}/{name}/{params}"),
                };
                put(
                    vec![if method.is_empty() { "GET" } else { method }.to_owned()],
                    path,
                    func.nd.line(),
                );
            }
        }
    }
}
