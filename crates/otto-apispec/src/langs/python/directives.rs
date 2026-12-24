//! What add-ons of Pyramid bring to the configuration, and code that waits for
//! the scan of a package.

use std::rc::Rc;

use super::interp::{Given, Py};
use super::routers::static_files;
use super::types::last;
use crate::ast::Nd;
use crate::langs::script::graph::{join_slash, Router};
use crate::langs::script::value::Val;

/// Callbacks of venusian with the object they are for.
const WAITING: &str = "pyramid:waiting";
const STATICS: &str = "pyramid:statics";

/// What `from django.urls import *` brings, for the libraries where old and small
/// projects write it.
pub(super) fn public_names(library: &str) -> &'static [&'static str] {
    match library {
        "django.conf.urls" | "django.conf.urls.defaults" => {
            &["patterns", "url", "include", "handler404", "handler500"]
        }
        "django.urls" => &[
            "path",
            "re_path",
            "include",
            "reverse",
            "reverse_lazy",
            "resolve",
        ],
        "django.http" => &[
            "HttpRequest",
            "HttpResponse",
            "HttpResponseRedirect",
            "HttpResponseNotFound",
            "HttpResponseBadRequest",
            "HttpResponseForbidden",
            "HttpResponseNotAllowed",
            "HttpResponseServerError",
            "JsonResponse",
            "FileResponse",
            "StreamingHttpResponse",
            "Http404",
        ],
        "django.shortcuts" => &[
            "render",
            "redirect",
            "get_object_or_404",
            "get_list_or_404",
            "render_to_response",
        ],
        "django.views.generic" => &[
            "View",
            "TemplateView",
            "RedirectView",
            "ListView",
            "DetailView",
            "CreateView",
            "UpdateView",
            "DeleteView",
            "FormView",
        ],
        "rest_framework.routers" => &["DefaultRouter", "SimpleRouter", "APIRootView"],
        "rest_framework.viewsets" => &[
            "ViewSet",
            "GenericViewSet",
            "ModelViewSet",
            "ReadOnlyModelViewSet",
            "ViewSetMixin",
        ],
        "rest_framework.generics" => &[
            "GenericAPIView",
            "CreateAPIView",
            "ListAPIView",
            "RetrieveAPIView",
            "DestroyAPIView",
            "UpdateAPIView",
            "ListCreateAPIView",
            "RetrieveUpdateAPIView",
            "RetrieveDestroyAPIView",
            "RetrieveUpdateDestroyAPIView",
        ],
        "rest_framework.decorators" => &["api_view", "action", "permission_classes"],
        "rest_framework.serializers" => &[
            "Serializer",
            "ModelSerializer",
            "HyperlinkedModelSerializer",
        ],
        "pyramid.view" => &["view_config", "view_defaults"],
        _ => &[],
    }
}

impl Py {
    /// Words of the configuration that come with an add-on.
    pub fn pyramid_addon(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let own = Val::Router(Rc::clone(router));
        // Pages of the add-on itself take every method.
        let page = |name: Val, pattern: &str| {
            let named = vec![("view".to_owned(), Val::ext("pyramid", &["page"]))];
            let given = Given {
                args: vec![name, Val::str(pattern)],
                named,
            };
            self.pyramid_call(router, "add_route", &given, at);
        };
        match name {
            "with_package" => return Some(own),
            // Runs when the configuration is committed.
            "action" => {
                let callable = given.get(1, "callable")?;
                if callable.is_callable() {
                    let args = given.get(2, "args").map(|a| a.items()).unwrap_or_default();
                    let named = given.get(3, "kw").map(|k| k.entries()).unwrap_or_default();
                    self.call_val(&callable, Given { args, named }, at);
                }
            }
            "add_handler" => {
                if self.pyramid_handler(router, given, at).is_none() {
                    let (file, line) =
                        at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
                    let what = given.text(1, "pattern").unwrap_or_default();
                    self.look_at(
                        &file,
                        line,
                        &what,
                        "The class of this handler was not found.",
                    );
                }
            }
            "get_settings" => return Some(self.pyramid_settings()),
            "maybe_dotted" => {
                let what = given.get(0, "dotted")?;
                return Some(match what.as_str() {
                    Some(text) => self.pyramid_name(&text, at).unwrap_or(what),
                    None => what,
                });
            }
            // pyramid_rpc: one address for all methods of the protocol
            "add_xmlrpc_endpoint" | "add_jsonrpc_endpoint" => {
                let mut given = given.clone();
                given
                    .named
                    .push(("view".to_owned(), Val::ext("pyramid", &["rpc"])));
                self.pyramid_call(router, "add_route", &given, at);
            }
            "add_xmlrpc_method" | "add_jsonrpc_method" => {}
            "pyramid_openapi3_spec" => {
                let route = given
                    .text(1, "route")
                    .unwrap_or_else(|| "/openapi.yaml".to_owned());
                page(Val::str("%spec"), &route);
                let front = route
                    .rsplit_once('.')
                    .map_or(route.as_str(), |(front, _)| front);
                page(Val::str("%spec.json"), &format!("{front}.json"));
            }
            "pyramid_openapi3_add_explorer" => {
                let route = given
                    .text(0, "route")
                    .unwrap_or_else(|| "/docs/".to_owned());
                page(Val::str("%explorer"), &route);
            }
            "pyramid_openapi3_register_routes" => {
                let (file, line) =
                    at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
                self.look_at(
                    &file,
                    line,
                    name,
                    "The routes of this application are written in its OpenAPI document.",
                );
            }
            _ => return None,
        }
        Some(Val::Null)
    }

    /// pyramid_handlers: `config.add_handler("hello", "/hello/{action}", Hello)`
    /// has a view for every method of the class that is exposed.
    fn pyramid_handler(&self, router: &Rc<Router>, given: &Given, at: Option<&Nd>) -> Option<()> {
        let pattern = given.text(1, "pattern")?;
        let handler = given.get(2, "handler")?;
        let handler = match handler.as_str() {
            Some(text) => self.pyramid_name(&text, at)?,
            None => handler,
        };
        let Val::Class(class) = &handler else {
            return None;
        };
        let fixed = given.text(3, "action");
        // None: only what has a decorator
        let every = !matches!(class.find_fixed("__autoexpose__"), Some(Val::Null));
        let mut seen: Vec<String> = Vec::new();
        for near in class.line_up() {
            for (method, func) in near.methods.borrow().iter() {
                if method.starts_with('_') || seen.contains(method) {
                    continue;
                }
                seen.push(method.clone());
                let marks: Vec<Vec<(String, Val)>> = func
                    .decorators
                    .iter()
                    .filter(|(d, _)| {
                        d.origin()
                            .is_some_and(|(p, n)| p == "pyramid_handlers" && last(&n) == "action")
                    })
                    .map(|(d, _)| d.as_call().map(|c| c.2.to_vec()).unwrap_or_default())
                    .collect();
                let views = match marks.is_empty() {
                    true if every || fixed.is_some() => vec![Vec::new()],
                    _ => marks,
                };
                for mut named in views {
                    let known = named.iter().position(|(k, _)| k == "name");
                    let name = known.and_then(|i| named.remove(i).1.as_str());
                    let name = name.unwrap_or_else(|| method.clone());
                    let path = match &fixed {
                        Some(action) if *action != name => continue,
                        Some(_) => pattern.clone(),
                        None => pattern.replace("{action}", &name).replace(":action", &name),
                    };
                    named.push(("view".to_owned(), Val::Func(Rc::clone(func))));
                    let args = vec![Val::str(format!("%handler {path} {name}")), Val::str(path)];
                    self.pyramid_call(router, "add_route", &Given { args, named }, at);
                }
            }
        }
        Some(())
    }

    /// Decorators of Pyramid that are called by hand, and venusian.attach().
    pub fn pyramid_outside(&self, callee: &Val, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let (pkg, name) = callee.origin()?;
        match (pkg, last(&name)) {
            ("venusian", "attach") if callee.as_call().is_none() => {
                let entry = Val::list(vec![given.get(0, "wrapped")?, given.get(1, "callback")?]);
                self.collect(WAITING, entry);
                None
            }
            // def api_view(**kw): return view_config(renderer="json", **kw)
            (
                "pyramid" | "cornice",
                "view_config"
                | "resource"
                | "exception_view_config"
                | "notfound_view_config"
                | "forbidden_view_config",
            ) => {
                callee.as_call()?;
                let target = given.args.first()?;
                let nd = match target {
                    Val::Func(func) => func.nd.clone(),
                    Val::Class(class) => class.nd.clone(),
                    _ => return None,
                };
                // The line of a route is that of its first decorator.
                let nd = nd
                    .parent()
                    .filter(|p| p.is("decorated_definition"))
                    .unwrap_or(nd);
                let entry = vec![
                    callee.clone(),
                    target.clone(),
                    Val::str(&nd.f.rel),
                    Val::Int(i64::from(nd.line())),
                ];
                self.collect(super::pyramid::VIEWS, Val::list(entry));
                if let Some(at) = at {
                    self.reached.borrow_mut().insert(at.id());
                }
                Some(target.clone())
            }
            _ => None,
        }
    }

    /// Run what waited for the scan, with the configuration of the application.
    pub fn pyramid_scanned(&self) {
        let waiting = self.shared_items(WAITING);
        if waiting.is_empty() {
            return;
        }
        let app = self
            .routers
            .borrow()
            .iter()
            .find(|r| r.framework == "pyramid" && r.is_app && r.prop("%service").is_none())
            .cloned();
        let app =
            app.unwrap_or_else(|| self.new_router("pyramid", true, Ok(String::new()), None, None));
        let context = Val::map(vec![
            ("config".to_owned(), Val::Router(app)),
            ("%row".to_owned(), Val::Null),
        ]);
        for one in &waiting {
            let parts = one.items();
            let [target, callback] = parts.as_slice() else {
                continue;
            };
            let name = match target {
                Val::Func(func) => Val::str(&func.name),
                Val::Class(class) => Val::str(&class.name),
                _ => Val::Nothing,
            };
            let given = Given::of(vec![context.clone(), name, target.clone()]);
            self.call_val(callback, given, None);
        }
    }

    /// Load the modules of a scanned package that nothing else leads to.
    pub fn pyramid_scan(&self, package: Option<&str>, ignore: Option<&Val>, at: Option<&Nd>) {
        let dir = match package {
            Some(text) => {
                self.pyramid_name(text, at);
                let from = at.map(|n| n.f.rel.clone()).unwrap_or_default();
                let level = text.len() - text.trim_start_matches('.').len();
                match self.project.resolve(&text[level..], level, &from) {
                    super::project::Target::File(rel) => match rel.strip_suffix("/__init__.py") {
                        Some(dir) => dir.to_owned(),
                        None => return,
                    },
                    super::project::Target::Folder(dir) => dir,
                    super::project::Target::Library(_) => return,
                }
            }
            None => match at {
                Some(nd) => crate::langs::script::dir_of(&nd.f.rel).to_owned(),
                None => return,
            },
        };
        let front = if dir.is_empty() {
            dir
        } else {
            format!("{dir}/")
        };
        // Any decorator may be one of the project's own that makes a view.
        let marked = |text: &str| {
            text.lines().any(|l| l.trim_start().starts_with('@'))
                || text.contains("cornice")
                || text.contains("venusian")
        };
        let all: Vec<String> = self
            .project
            .sources
            .texts
            .iter()
            .filter(|(rel, text)| rel.starts_with(&front) && rel.ends_with(".py") && marked(text))
            .map(|(rel, _)| rel.clone())
            .collect();
        // Dotted names, or a dot and the name below the package
        let whole = package.filter(|p| !p.starts_with('.')).unwrap_or_default();
        let left_out: Vec<String> = ignore
            .map(|i| {
                if i.as_str().is_some() {
                    vec![i.clone()]
                } else {
                    i.items()
                }
            })
            .unwrap_or_default()
            .iter()
            .filter_map(Val::as_str)
            .map(|name| {
                let below = name.strip_prefix(&format!("{whole}."));
                let below = below.or_else(|| name.strip_prefix('.')).unwrap_or(&name);
                format!("{front}{}", below.replace('.', "/"))
            })
            .collect();
        for rel in all {
            let module = rel.trim_end_matches(".py").trim_end_matches("/__init__");
            let ignored = left_out.iter().any(|out| {
                module
                    .strip_prefix(out.as_str())
                    .is_some_and(|m| m.is_empty() || m.starts_with('/'))
            });
            if ignored {
                self.shared
                    .borrow_mut()
                    .insert(format!("pyramid:ignored:{rel}"), Val::Null);
            } else {
                self.load(&rel);
            }
        }
    }

    /// Files of a static view, which also belong to an included configuration.
    pub fn pyramid_static(&self, path: Result<String, String>, place: (String, u32)) {
        let path = match path {
            Ok(path) => ("path".to_owned(), Val::str(path)),
            Err(code) => ("code".to_owned(), Val::str(code)),
        };
        let items = vec![
            path,
            ("file".to_owned(), Val::str(place.0)),
            ("line".to_owned(), Val::Int(i64::from(place.1))),
        ];
        self.collect(STATICS, Val::map(items));
    }

    pub fn pyramid_statics(&self, router: &Rc<Router>) {
        for one in self.shared_items(STATICS) {
            let path = match one.entry("path").and_then(|p| p.as_str()) {
                Some(path) => Ok(path),
                None => Err(one
                    .entry("code")
                    .and_then(|c| c.as_str())
                    .unwrap_or_default()),
            };
            let place = super::pyramid::place_of(&one);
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
    }

    pub fn has_statics(&self) -> bool {
        self.shared.borrow().contains_key(STATICS)
    }

    /// Services that answer at a route of Pyramid take its path.
    pub fn service_routes(&self, routes: &[Val]) -> Vec<String> {
        let mut used = Vec::new();
        for router in self
            .routers
            .borrow()
            .iter()
            .filter(|r| r.prop("%service").is_some())
        {
            let Some(name) = router.prop("%route").and_then(|r| r.as_str()) else {
                continue;
            };
            let route = routes
                .iter()
                .find(|r| r.entry("name").and_then(|n| n.as_str()).as_ref() == Some(&name));
            if let Some(path) = route.and_then(|r| r.entry("path")).and_then(|p| p.as_str()) {
                router.data.borrow_mut().prefix = Ok(path);
                used.push(name);
            }
        }
        used
    }
}

/// The address below which a static view answers.
pub(super) fn static_path(base: &str, name: &str) -> String {
    format!("{}/{{path}}", join_slash(base, name).trim_end_matches('/'))
}
