//! Pyramid and Cornice: routes by name, and the views that belong to them.

use std::rc::Rc;

use super::interp::{Given, Kind, Py};
use super::login::{alternatives, any, Way};
use super::ops::{names_of, Info};
use super::paths::Form;
use super::project::Target;
use super::routers::{method_list, verb};
use super::traversal::LooseView;
use super::types::{called, last, named};
use crate::ast::Nd;
use crate::langs::script::graph::{join_slash, Flat, PathText, Router};
use crate::langs::script::record::merge_replies;
use crate::langs::script::record::{string_schema, Record};
use crate::langs::script::value::{put, Class, Func, Http, Slot, Val};
use crate::model::{any_of, object_schema, unknown_schema, Auth, Op, Request, Scheme};

pub(super) const ROUTES: &str = "pyramid:routes";
pub(super) const VIEWS: &str = "pyramid:views";
/// Places in the code that were read without giving an operation.
const KNOWN: &str = "found:known";
const POLICIES: &str = "pyramid:policies";
/// The errors one Cornice view collected.
const ERRORS: &str = "local:%errors";

/// Settings of the whole application that are given by name.
const SETTINGS: &[(&str, &str)] = &[
    ("set_default_permission", "pyramid:permission"),
    ("set_root_factory", "pyramid:root"),
    ("set_session_factory", "pyramid:session"),
];

impl Py {
    pub fn shared_items(&self, key: &str) -> Vec<Val> {
        self.shared
            .borrow()
            .get(key)
            .map(Val::items)
            .unwrap_or_default()
    }

    /// Take over what a Configurator is made with.
    pub fn pyramid_setup(&self, given: &Given) {
        if let Some(settings) = given.name("settings") {
            self.pyramid_settings_add(&Given::of(vec![settings]));
        }
        for (name, key) in [
            ("default_permission", "pyramid:permission"),
            ("root_factory", "pyramid:root"),
            ("session_factory", "pyramid:session"),
        ] {
            if let Some(val) = given.name(name).filter(|v| !v.is_nothing()) {
                self.shared.borrow_mut().insert(key.to_owned(), val);
            }
        }
        for name in ["security_policy", "authentication_policy"] {
            if let Some(val) = given.name(name).filter(|v| !v.is_nothing()) {
                self.collect(POLICIES, val);
            }
        }
    }

    /// The end of a with block.
    pub fn left(&self, val: &Val) {
        let Some(router) = val.entry("%config").and_then(|r| r.as_router()) else {
            return;
        };
        router.set_prop("%prefix", val.entry("%before").unwrap_or(Val::Nothing));
    }

    fn prefix_below(&self, router: &Rc<Router>, more: Option<Val>) -> Val {
        let base = router.prop("%prefix").unwrap_or(Val::Nothing);
        let Some(more) = more.filter(|m| !m.is_nothing()) else {
            return base;
        };
        match (self.path_text(&base), self.path_text(&more)) {
            (Ok(a), Ok(b)) => Val::str(join_slash(&a, &b)),
            _ => more,
        }
    }

    pub fn pyramid_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        if router.prop("%service").is_some() {
            return self.service_call(router, name, given, at);
        }
        let (file, line) = at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
        let own = Val::Router(Rc::clone(router));
        match name {
            "add_route" => {
                let pattern = given
                    .get(1, "pattern")
                    .or_else(|| given.name("path"))
                    .unwrap_or(Val::Nothing);
                let base = self.path_text(&router.prop("%prefix").unwrap_or(Val::Nothing));
                let path = match (base, self.path_text(&pattern)) {
                    (Ok(base), Ok(path)) if base.is_empty() => Ok(path),
                    // The front alone, without a slash behind it
                    (Ok(base), Ok(path))
                        if path.is_empty()
                            && given.name("inherit_slash").and_then(|i| i.as_bool())
                                == Some(true) =>
                    {
                        Ok(base)
                    }
                    (Ok(base), Ok(path)) => Ok(format!(
                        "{}/{}",
                        base.trim_end_matches('/'),
                        path.trim_start_matches('/')
                    )),
                    (Err(code), _) | (_, Err(code)) => Err(code),
                };
                let mut items = vec![
                    (
                        "name".to_owned(),
                        given.get(0, "name").unwrap_or(Val::Nothing),
                    ),
                    ("options".to_owned(), given.table()),
                    ("file".to_owned(), Val::str(file)),
                    ("line".to_owned(), Val::Int(i64::from(line))),
                    ("unsure".to_owned(), Val::Bool(self.unsure.get() > 0)),
                ];
                match path {
                    Ok(path) => items.push(("path".to_owned(), Val::str(path))),
                    Err(code) => items.push(("code".to_owned(), Val::str(code))),
                }
                self.collect(ROUTES, Val::map(items));
            }
            "add_view" => {
                let dec = Val::call(
                    Val::ext("pyramid", &["view", "view_config"]),
                    Vec::new(),
                    given.named.clone(),
                    at,
                );
                let mut view = given.get(0, "view").unwrap_or(Val::Nothing);
                if let Some(text) = view.as_str() {
                    view = self.pyramid_name(&text, at).unwrap_or(view);
                }
                let entry = Val::list(vec![dec, view, Val::str(file), Val::Int(i64::from(line))]);
                self.collect(VIEWS, entry);
            }
            "add_exception_view" => {
                let what = given.name("context").or_else(|| given.name("exc"));
                if let (Some(what), Some(view)) = (what, given.get(0, "view")) {
                    self.failures.borrow_mut().push((what, view));
                }
            }
            "add_notfound_view" | "add_forbidden_view" => {
                if let Some(view) = given.get(0, "view") {
                    self.failure_view(
                        name == "add_notfound_view",
                        view,
                        given.name("append_slash"),
                    );
                }
            }
            "add_directive" => {
                let name = given.text(0, "name")?;
                let func = given.get(1, "directive").unwrap_or(Val::Nothing);
                let func = match func.as_str() {
                    Some(text) => self.pyramid_name(&text, at).unwrap_or(func),
                    None => func,
                };
                self.shared
                    .borrow_mut()
                    .insert(format!("pyramid:directive:{name}"), func);
            }
            "add_static_view" => {
                // A name with a host only makes links.
                let path = given.get(0, "name").unwrap_or(Val::Nothing);
                let text = self.path_text(&path);
                if !text.as_ref().is_ok_and(|t| t.contains("//")) {
                    let base = self.path_text(&router.prop("%prefix").unwrap_or(Val::Nothing));
                    let whole = match (base, text) {
                        (Ok(base), Ok(path)) => Ok(super::directives::static_path(&base, &path)),
                        (Err(code), _) | (_, Err(code)) => Err(code),
                    };
                    self.pyramid_static(whole, (file, line));
                }
            }
            "include" => {
                let what = given.get(0, "callable").unwrap_or(Val::Nothing);
                let target = match what.as_str() {
                    Some(text) => match self.pyramid_name(&text, at) {
                        Some(found) => found,
                        None => {
                            if text.starts_with('.') {
                                self.look_at(
                                    &file,
                                    line,
                                    &text,
                                    "What is included here could not be found.",
                                );
                            }
                            self.registered(at);
                            return Some(Val::Null);
                        }
                    },
                    None => what,
                };
                let target = match target {
                    Val::Module(id) => self.module_name(id, "includeme").unwrap_or(Val::Nothing),
                    other => other,
                };
                if target.is_callable() {
                    let child = self.new_router("pyramid", false, Ok(String::new()), None, at);
                    child.set_prop(
                        "%prefix",
                        self.prefix_below(router, given.get(1, "route_prefix")),
                    );
                    self.call_val(&target, Given::of(vec![Val::Router(child)]), at);
                }
            }
            "route_prefix_context" => {
                let before = router.prop("%prefix").unwrap_or(Val::Nothing);
                router.set_prop(
                    "%prefix",
                    self.prefix_below(router, given.get(0, "route_prefix")),
                );
                return Some(Val::map(vec![
                    ("%config".to_owned(), own),
                    ("%before".to_owned(), before),
                ]));
            }
            "scan" => {
                let ignore = given.get(2, "ignore").or_else(|| given.name("ignore"));
                let package = given.get(0, "package");
                let name = match &package {
                    // config.scan(views), with the module itself
                    Some(Val::Module(id)) => {
                        let rel = self.modules.borrow().get(*id).map(|m| m.rel.clone());
                        rel.map(|rel| {
                            let name = rel.trim_end_matches(".py").trim_end_matches("/__init__");
                            name.replace('/', ".")
                        })
                    }
                    Some(other) => other.as_str(),
                    None => None,
                };
                if name.is_none() && package.is_some_and(|p| !p.is_nothing()) {
                    self.look_at(
                        &file,
                        line,
                        "scan(...)",
                        "Which package is scanned is not known.",
                    );
                } else {
                    self.pyramid_scan(name.as_deref(), ignore.as_ref(), at);
                }
            }
            "set_security_policy" | "set_authentication_policy" => {
                if let Some(val) = given
                    .args
                    .first()
                    .or_else(|| given.named.first().map(|(_, v)| v))
                {
                    self.collect(POLICIES, val.clone());
                }
            }
            "set_jwt_authentication_policy" | "set_jwt_cookie_authentication_policy" => {
                let word = if name.contains("cookie") {
                    "JWTCookieAuthenticationPolicy"
                } else {
                    "JWTAuthenticationPolicy"
                };
                let made = Val::call(
                    Val::ext("pyramid_jwt", &[word]),
                    Vec::new(),
                    given.named.clone(),
                    at,
                );
                self.collect(POLICIES, made);
            }
            "add_settings" => self.pyramid_settings_add(given),
            "add_cornice_service"
            | "add_cornice_resource"
            | "commit"
            | "make_wsgi_app"
            | "add_renderer"
            | "add_request_method"
            | "add_tween"
            | "add_subscriber"
            | "set_authorization_policy"
            | "override_asset"
            | "set_request_factory"
            | "add_response_adapter"
            | "set_default_csrf_options"
            | "add_translation_dirs"
            | "begin"
            | "end" => {}
            _ => {
                // A word of its own, made with add_directive
                let own_word = self
                    .shared
                    .borrow()
                    .get(&format!("pyramid:directive:{name}"))
                    .cloned();
                if let Some(func) = own_word {
                    let mut args = vec![own];
                    args.extend(given.args.iter().cloned());
                    let named = given.named.clone();
                    let done = self.call_val(&func, Given { args, named }, at);
                    self.registered(at);
                    return Some(done);
                }
                if let Some(val) = self.pyramid_addon(router, name, given, at) {
                    self.registered(at);
                    return Some(val);
                }
                let (_, key) = SETTINGS.iter().find(|(n, _)| *n == name)?;
                if let Some(val) = given
                    .args
                    .first()
                    .or_else(|| given.named.first().map(|(_, v)| v))
                {
                    self.shared
                        .borrow_mut()
                        .insert((*key).to_owned(), val.clone());
                }
            }
        }
        self.registered(at);
        Some(Val::Null)
    }

    /// The view for addresses nobody answers, or for those who may not call.
    fn failure_view(&self, missing: bool, view: Val, slash: Option<Val>) {
        let status = if missing { 404 } else { 403 };
        self.failures.borrow_mut().push((Val::Int(status), view));
        let slash = slash.is_some_and(|s| s.truthy() != Some(false) && !s.is_nothing());
        if missing && slash {
            self.shared
                .borrow_mut()
                .insert("pyramid:slash".to_owned(), Val::Bool(true));
        }
    }

    /// Something by its dotted name, which may begin at the package.
    pub fn pyramid_name(&self, text: &str, at: Option<&Nd>) -> Option<Val> {
        // "pkg.module:name" is the same as "pkg.module.name".
        let text = &text.replace(':', ".");
        let level = text.len() - text.trim_start_matches('.').len();
        if level == 0 {
            return self.dotted(text);
        }
        let from = at.map(|n| n.f.rel.clone()).unwrap_or_default();
        let name = &text[level..];
        if let found @ Target::File(_) = self.project.resolve(name, level, &from) {
            return Some(self.target_value(&found));
        }
        let (module, item) = name.rsplit_once('.')?;
        match self.project.resolve(module, level, &from) {
            Target::File(rel) => self.module_name(self.load(&rel)?.id, item),
            _ => None,
        }
    }

    // ----- Cornice -----

    fn service_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        if let Some(method) = verb(name) {
            return Some(self.pending(router, Some(vec![method]), Val::Nothing, given, at));
        }
        if name == "add_view" {
            let methods = given.get(0, "method").map(|m| method_list(&m));
            let mut view = given.get(1, "view").unwrap_or(Val::Nothing);
            // The name of a method of klass
            if let (Some(text), Some(Val::Class(class))) = (view.as_str(), given.name("klass")) {
                if let Some(func) = class.find_method(&text) {
                    view = view_of(&Val::Func(func), Some(&class));
                }
            }
            let place = at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
            self.add_handler(
                router,
                methods,
                &Val::str(""),
                &view,
                Some(given.table()),
                place,
            );
            self.registered(at);
            return Some(Val::Null);
        }
        None
    }

    /// @resource(collection_path='/users', path='/users/{id}') on a class
    fn cornice_resource(
        &self,
        router: &Rc<Router>,
        dec: &Val,
        class: &Rc<Class>,
        place: &(String, u32),
    ) {
        let shared = match dec.as_call() {
            Some((_, _, named)) => named.to_vec(),
            None => Vec::new(),
        };
        for (key, front) in [("path", ""), ("collection_path", "collection_")] {
            let Some(path) = named(dec, key) else {
                continue;
            };
            for word in super::routers::VERBS {
                let Some(func) = class.find_method(&format!("{front}{word}")) else {
                    continue;
                };
                // @view(schema=..., renderer=...) on the method
                let mut options = shared.clone();
                for (mark, _) in &func.decorators {
                    if called(mark).is_some_and(|(p, n)| p == "cornice" && n == "view") {
                        if let Some((_, _, more)) = mark.as_call() {
                            for (key, val) in more {
                                put(&mut options, key, val.clone());
                            }
                        }
                    }
                }
                put(&mut options, "%service", Val::Bool(true));
                let whole = self
                    .path_text(&path)
                    .and_then(|p| match self.front_of_all() {
                        Some(front) => front.map(|front| join_slash(&front, &p)),
                        None => Ok(p),
                    });
                let own = (func.nd.f.rel.clone(), func.nd.line());
                let place = if own.1 == 0 { place.clone() } else { own };
                self.put_route(
                    router,
                    vec![word.to_uppercase()],
                    whole,
                    view_of(&Val::Func(func), Some(class)),
                    Some(Val::map(options)),
                    place,
                    false,
                );
            }
        }
    }

    // ----- Putting routes and views together -----

    /// Match the views with the routes they are for.
    pub fn pyramid_finish(&self) {
        self.pyramid_scanned();
        let views = self.shared_items(VIEWS);
        let routes = self.shared_items(ROUTES);
        self.service_prefix();
        if views.is_empty() && routes.is_empty() && !self.has_statics() {
            return;
        }
        let router = self.new_router("pyramid", true, Ok(String::new()), None, None);
        self.pyramid_statics(&router);
        let taken = self.service_routes(&routes);
        let name_of = |r: &Val| r.entry("name").and_then(|n| n.as_str()).unwrap_or_default();
        let mut used: Vec<bool> = routes.iter().map(|r| taken.contains(&name_of(r))).collect();
        let mut loose = Vec::new();
        for view in &views {
            self.pyramid_view(&router, view, &routes, &mut used, &mut loose);
        }
        // Some belong to a route that goes on in a tree, the others to the tree
        // of the application.
        let (on_route, free): (Vec<_>, Vec<_>) = loose.into_iter().partition(|v: &LooseView| {
            v.options
                .entry("route_name")
                .is_some_and(|n| !n.is_nothing())
        });
        for (at, route) in routes
            .iter()
            .enumerate()
            .filter(|(_, r)| Self::traverse_front(r).is_some())
        {
            let name = route.entry("name").and_then(|n| n.as_str());
            let own: Vec<LooseView> = on_route
                .iter()
                .filter(|v| v.options.entry("route_name").and_then(|n| n.as_str()) == name)
                .cloned()
                .collect();
            if !own.is_empty() {
                used[at] = true;
                self.traverse_views(&router, route, &own);
            }
        }
        self.loose_views(&router, &free);
        for (route, used) in routes.iter().zip(&used) {
            let options = route.entry("options").unwrap_or(Val::Nothing);
            // static=True is only there for links.
            if *used || options.entry("static").and_then(|s| s.as_bool()) == Some(true) {
                continue;
            }
            if let Some(view) = options.entry("view") {
                let class = match &view {
                    Val::Func(func) => self.class_with(func),
                    _ => None,
                };
                self.put_view(
                    &router,
                    route,
                    view_of(&view, class.as_ref()),
                    &options,
                    place_of(route),
                );
                continue;
            }
            let (file, line) = place_of(route);
            let text = route
                .entry("path")
                .or_else(|| route.entry("code"))
                .and_then(|p| p.as_str());
            self.look_at(
                &file,
                line,
                &text.unwrap_or_default(),
                "No view for this route was found.",
            );
        }
    }

    /// `Err` when it is worked out at run time.
    fn front_of_all(&self) -> Option<PathText> {
        self.routers
            .borrow()
            .iter()
            .filter(|r| r.framework == "pyramid" && r.is_app && r.prop("%service").is_none())
            .filter_map(|r| r.prop("%prefix"))
            .find(|p| !p.is_nothing() && !matches!(p, Val::Null))
            .map(|p| self.path_text(&p))
            .filter(|p| p.as_ref().map_or(true, |p| !p.is_empty()))
    }

    /// A prefix of the application is in front of its services too.
    fn service_prefix(&self) {
        let Some(prefix) = self.front_of_all() else {
            return;
        };
        let routers = self.routers.borrow().clone();
        for router in routers.iter().filter(|r| r.prop("%service").is_some()) {
            let own = router.data.borrow().prefix.clone();
            router.data.borrow_mut().prefix = match &prefix {
                Ok(prefix) => own.map(|p| join_slash(prefix, &p)),
                Err(code) => Err(code.clone()),
            };
        }
    }

    fn pyramid_view(
        &self,
        router: &Rc<Router>,
        view: &Val,
        routes: &[Val],
        used: &mut [bool],
        loose: &mut Vec<LooseView>,
    ) {
        let parts = view.items();
        let [dec, target, file, line] = parts.as_slice() else {
            return;
        };
        let place = (
            file.as_str().unwrap_or_default(),
            line.as_int()
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
        );
        let ignored = format!("pyramid:ignored:{}", place.0);
        if self.shared.borrow().contains_key(&ignored) {
            self.known_place(&place);
            return;
        }
        let word = called(dec).map(|(_, w)| w).unwrap_or_default();
        if word == "resource" {
            if let Val::Class(class) = target {
                self.cornice_resource(router, dec, class, &place);
            }
            return;
        }
        let class = match target {
            Val::Class(class) => Some(Rc::clone(class)),
            Val::Func(func) => self.class_with(func),
            _ => None,
        };
        // What view_defaults of the class says comes first.
        let mut options = Vec::new();
        let mut line_up = class.as_ref().map(|c| c.line_up()).unwrap_or_default();
        line_up.reverse();
        for near in &line_up {
            for (mark, _) in &near.decorators {
                if called(mark).is_some_and(|(_, n)| n == "view_defaults") {
                    if let Some((_, _, more)) = mark.as_call() {
                        for (key, val) in more {
                            put(&mut options, key, val.clone());
                        }
                    }
                }
            }
        }
        if let Some((_, _, more)) = dec.as_call() {
            for (key, val) in more {
                put(&mut options, key, val.clone());
            }
        }
        let options = Val::map(options);
        let mut target = target.clone();
        if let (Val::Class(class), Some(attr)) =
            (&target, options.entry("attr").and_then(|a| a.as_str()))
        {
            if let Some(func) = class.find_method(&attr) {
                target = Val::Func(func);
            }
        }
        let handler = view_of(&target, class.as_ref());
        if matches!(
            word.as_str(),
            "notfound_view_config" | "forbidden_view_config"
        ) {
            self.failure_view(
                word == "notfound_view_config",
                target,
                options.entry("append_slash"),
            );
            return;
        }
        if word == "exception_view_config" {
            let what = options
                .entry("context")
                .or_else(|| dec.as_call().and_then(|(_, args, _)| args.first().cloned()));
            if let Some(what) = what {
                self.failures.borrow_mut().push((what, target));
            }
            return;
        }
        let Some(name) = options.entry("route_name").filter(|n| !n.is_nothing()) else {
            if let Some(what) = options.entry("context") {
                let exception = match &what {
                    Val::Class(class) => class.outside_bases().iter().any(|(p, n)| {
                        n.ends_with("Exception")
                            || n.ends_with("Error")
                            || p == "pyramid" && last(n).starts_with("HTTP")
                    }),
                    other => other.ext_name().is_some_and(|(_, n)| {
                        last(&n).starts_with("HTTP") || n.ends_with("Exception")
                    }),
                };
                if exception {
                    self.failures.borrow_mut().push((what, target));
                    return;
                }
            }
            loose.push(LooseView {
                options,
                handler,
                place,
            });
            return;
        };
        if !self.traversing(Some(&name)).is_empty() {
            loose.push(LooseView {
                options,
                handler,
                place,
            });
            return;
        }
        let mut found = false;
        for (route, used) in routes.iter().zip(used.iter_mut()) {
            // A name that is worked out is the same when it is the same value.
            let same = route.entry("name").is_some_and(|n| match (&n, &name) {
                (Val::Sym(a), Val::Sym(b)) => Rc::ptr_eq(a, b),
                _ => n.as_str().is_some() && n.as_str() == name.as_str(),
            });
            if same {
                found = true;
                *used = true;
                self.put_view(router, route, handler.clone(), &options, place.clone());
            }
        }
        if !found {
            let text = name.as_str().unwrap_or_else(|| name.words());
            self.look_at(
                &place.0,
                place.1,
                &text,
                "The route this view belongs to was not found.",
            );
        }
    }

    fn put_view(
        &self,
        router: &Rc<Router>,
        route: &Val,
        handler: Val,
        options: &Val,
        place: (String, u32),
    ) {
        let about = route.entry("options").unwrap_or(Val::Nothing);
        let methods = options
            .entry("request_method")
            .filter(|m| !m.is_nothing())
            .or_else(|| about.entry("request_method").filter(|m| !m.is_nothing()))
            .map(|m| method_list(&m))
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| vec!["ANY".to_owned()]);
        let path = match route.entry("path").and_then(|p| p.as_str()) {
            Some(path) => Ok(path),
            None => Err(route
                .entry("code")
                .and_then(|c| c.as_str())
                .unwrap_or_default()),
        };
        let mut merged = options.entries();
        if let Some(factory) = about.entry("factory") {
            put(&mut merged, "%factory", factory);
        }
        // What the address needs from outside is written at the route.
        let place = if path.is_err() {
            self.known_place(&place);
            place_of(route)
        } else {
            place
        };
        if about.entry("traverse").is_some() {
            if let Some(line) = self.traversed(&about) {
                put(&mut merged, "%line", Val::list(line));
            }
        }
        let unsure = route.entry("unsure").and_then(|u| u.as_bool()) == Some(true);
        let before = self.unsure.replace(u32::from(unsure));
        self.put_route(
            router,
            methods,
            path,
            handler,
            Some(Val::map(merged)),
            place,
            false,
        );
        self.unsure.set(before);
    }

    /// The class a function was written in.
    fn class_with(&self, func: &Rc<Func>) -> Option<Rc<Class>> {
        if let Some(owner) = &func.owner {
            return Some(Rc::clone(owner));
        }
        self.classes
            .borrow()
            .iter()
            .find(|c| {
                c.methods
                    .borrow()
                    .iter()
                    .any(|(_, f)| f.nd.id() == func.nd.id())
            })
            .cloned()
    }

    // ----- Following a view -----

    pub fn pyramid_op(
        &self,
        flat: &Flat,
        handler: &Val,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        let options = flat.route.options.clone().unwrap_or(Val::Nothing);
        let service = flat.chain.iter().any(|r| r.prop("%service").is_some())
            || options.entry("%service").is_some();
        let (target, class) = match handler {
            Val::Map(_) => (
                handler.entry("%target").unwrap_or(Val::Nothing),
                handler.entry("%class").and_then(|c| self.class_of(&c)),
            ),
            other => (other.clone(), None),
        };
        let func = match &target {
            Val::Func(func) => Some(Rc::clone(func)),
            Val::Class(class) => class.find_method("__call__"),
            _ => None,
        };
        let class = class.or_else(|| match &target {
            Val::Class(class) => Some(Rc::clone(class)),
            _ => None,
        });
        let Some(func) = func else {
            return self.enter(way, Record::default(), info, || false);
        };
        self.name_handler(&func, info);
        if info.handler == func.name {
            if let Some(class) = &class {
                info.handler = format!("{}.{}", class.name, func.name);
            }
        }
        for key in ["tags", "summary", "description", "operation_id"] {
            if let Some(val) = options.entry(key) {
                info.say(key, &val);
            }
        }
        way.session = self.pyramid_session();
        let policies = self.shared_items(POLICIES);
        let known = policies
            .iter()
            .map(|p| self.pyramid_policy(p))
            .collect::<Vec<_>>();
        self.pyramid_permission(&options, &known, way);
        // A view may ask for the user by itself.
        if way.auth.is_none() {
            for auth in &known {
                if let Auth::Schemes { any_of, .. } = auth {
                    let all: Vec<Scheme> = any_of.iter().flatten().cloned().collect();
                    way.offer(&all);
                }
            }
        }
        for dec in options
            .entry("decorator")
            .map(|d| d.items())
            .unwrap_or_default()
        {
            self.pass(&dec, true, way);
        }
        self.pass_decorators(&func, None, way);
        let request = Val::http(Http::Request("pyramid"));
        let declared = self.recorded(|| {
            // Whatever the pattern of the route says, the view gets text.
            for name in names_of(&form.path) {
                self.note(|r| r.read(Slot::Path, &name, string_schema(), true));
            }
            self.predicates(&options);
            self.cornice_checks(&options);
        });
        for check in options
            .entry("validators")
            .map(|v| v.items())
            .unwrap_or_default()
        {
            if matches!(check, Val::Func(_)) {
                self.pass(&check, true, way);
            }
        }
        self.matchdict(flat, form);
        let line = options
            .entry("%line")
            .map(|l| l.items())
            .unwrap_or_default();
        let mut context = line.first().cloned().unwrap_or_else(|| Val::opaque(None));
        let factory = options
            .entry("%factory")
            .or_else(|| options.entry("factory"))
            .or_else(|| self.shared.borrow().get("pyramid:root").cloned());
        if let Some(factory) = factory.filter(|f| line.is_empty() && f.is_callable()) {
            let record = self.sub_record_of(|| {
                context = self.call_val(&factory, Given::of(vec![request.clone()]), None);
            });
            way.follow(record, "factory", true);
        }
        let renderer = options.entry("renderer").and_then(|r| r.as_str());
        let mut record = self.enter(way, declared, info, || {
            let args = |nd: &Nd, own: usize| {
                let params = self.params_of(nd);
                let plain: Vec<_> = params
                    .iter()
                    .skip(own)
                    .filter(|p| p.kind == Kind::Plain)
                    .collect();
                if plain.first().is_some_and(|p| p.name == "request") {
                    vec![request.clone(), context.clone()]
                } else if plain.iter().filter(|p| p.default.is_none()).count() > 1 {
                    vec![context.clone(), request.clone()]
                } else {
                    vec![request.clone()]
                }
            };
            let done = match &class {
                Some(class) => {
                    let first = class
                        .find_method("__init__")
                        .map_or_else(|| vec![request.clone()], |init| args(&init.nd, 1));
                    let owner = self.instance(class, Given::of(first), None);
                    // A service calls its methods without anything.
                    self.call_func(&func, Given::default(), Some(owner), None)
                }
                None => self.call_func(&func, Given::of(args(&func.nd, 0)), None, None),
            };
            self.rendered(&done, renderer.as_deref(), service);
            true
        });
        self.cornice_errors(&mut record);
        if way.auth.is_none() {
            // Nothing asked for the login that the application knows.
            way.offered.clear();
        }
        record.denies = false;
        record
    }

    /// request.matchdict: everything in it is text, and the rest of an address
    /// is a list of its segments.
    fn matchdict(&self, flat: &Flat, form: &Form) {
        let raw = flat.route.path.clone().unwrap_or_default();
        let table = names_of(&form.path)
            .into_iter()
            .map(|name| {
                let val = if raw.ends_with(&format!("*{name}")) {
                    Val::shaped(serde_json::json!({"type": "array", "items": {"type": "string"}}))
                } else {
                    Val::http(Http::Field(Slot::Path, name.clone()))
                };
                (name, val)
            })
            .collect();
        self.shared
            .borrow_mut()
            .insert("local:%params".to_owned(), Val::map(table));
    }

    /// What a view asks of the request before it is taken: request_param='q'
    /// or header='X-Key:abc'.
    fn predicates(&self, options: &Val) {
        for (key, slot, end) in [
            ("request_param", Slot::Query, '='),
            ("header", Slot::Header, ':'),
        ] {
            for one in options.entry(key).map(|v| v.items()).unwrap_or_default() {
                if let Some(text) = one.as_str() {
                    let name = text.split(end).next().unwrap_or("").trim().to_owned();
                    self.note(|r| r.read(slot, &name, string_schema(), true));
                }
            }
        }
    }

    /// Follow code with a record of its own, inside another one or not.
    fn sub_record_of(&self, work: impl FnOnce()) -> Record {
        if self.following() {
            self.sub_record(work)
        } else {
            self.recorded(work)
        }
    }

    /// What the renderer of a view makes of the value it returned.
    fn rendered(&self, done: &Val, renderer: Option<&str>, service: bool) {
        let answer = |val: &Val| {
            matches!(val.as_http(), Some(Http::Response(_))) || val.entry("%reply").is_some()
        };
        let ready = match done {
            Val::OneOf(all) => all.iter().any(answer),
            other => answer(other),
        };
        if ready {
            self.returned(done, 200);
            return;
        }
        let (mime, schema) = match renderer {
            None if !service => {
                self.returned(done, 200);
                return;
            }
            None | Some("json" | "simplejson" | "jsonp") => {
                let schema = if done.is_nothing() {
                    unknown_schema()
                } else {
                    self.schema_of(done)
                };
                ("application/json", schema)
            }
            Some("string") => ("text/plain", string_schema()),
            Some(text) if text.ends_with(".xml") => ("application/xml", string_schema()),
            Some(text) if text.contains('.') => ("text/html", string_schema()),
            Some(_) => ("application/json", self.schema_of(done)),
        };
        let raised = self
            .records
            .borrow()
            .last()
            .is_some_and(|r| !r.replies.is_empty());
        if done.is_nothing() && raised {
            return;
        }
        self.note(|r| {
            let status = r.status.unwrap_or(200);
            r.reply(Some(status), Some(mime.to_owned()), Some(schema));
        });
    }

    /// Schemas and validators of a Cornice view.
    fn cornice_checks(&self, options: &Val) {
        let Some(schema) = options.entry("schema").filter(|s| !s.is_nothing()) else {
            return;
        };
        let names: Vec<String> = options
            .entry("validators")
            .map(|v| v.items())
            .unwrap_or_default()
            .iter()
            .filter_map(|v| v.ext_name().map(|(_, n)| last(&n).to_owned()))
            .collect();
        let whole = self.stated_schema(&schema);
        self.shared
            .borrow_mut()
            .insert("local:%validated".to_owned(), Val::shaped(whole.clone()));
        let mut some = false;
        for (word, place) in [
            ("_body_validator", "json"),
            ("_querystring_validator", "query"),
            ("_path_validator", "path"),
            ("_headers_validator", "headers"),
            ("_cookies_validator", "cookies"),
        ] {
            if names.iter().any(|n| n.ends_with(word)) {
                self.takes(place, whole.clone(), None, true);
                some = true;
            }
        }
        if some {
            return;
        }
        // One schema with a part for each place.
        let table = self.settled(&whole);
        let mut parts = false;
        for (key, place) in [
            ("body", "json"),
            ("querystring", "query"),
            ("path", "path"),
            ("header", "headers"),
            ("headers", "headers"),
            ("cookies", "cookies"),
        ] {
            if let Some(part) = table.get("properties").and_then(|p| p.get(key)) {
                self.takes(place, part.clone(), None, true);
                parts = true;
            }
        }
        if !parts {
            self.takes("json", whole, None, true);
        }
    }

    /// request.errors of Cornice: a list that becomes the answer when something
    /// was added to it.
    pub fn cornice_list(&self) -> Val {
        let mut shared = self.shared.borrow_mut();
        let list = shared.entry(ERRORS.to_owned()).or_insert_with(|| {
            super::interp::open_map(vec![("%errors".to_owned(), Val::Bool(false))])
        });
        list.clone()
    }

    fn cornice_errors(&self, record: &mut Record) {
        let Some(list) = self.shared.borrow().get(ERRORS).cloned() else {
            return;
        };
        if list.entry("%errors").and_then(|e| e.as_bool()) != Some(true) {
            return;
        }
        let status = list.entry("status").and_then(|s| s.as_int()).unwrap_or(400);
        let one = object_schema(
            ["location", "name", "description"]
                .map(|n| (n.to_owned(), string_schema()))
                .to_vec(),
            Vec::new(),
        );
        let body = object_schema(
            vec![
                ("status".to_owned(), string_schema()),
                (
                    "errors".to_owned(),
                    serde_json::json!({"type": "array", "items": one}),
                ),
            ],
            vec!["status".to_owned(), "errors".to_owned()],
        );
        // A view that leaves early after an error has nothing to give.
        for reply in &mut record.replies {
            if reply.status == Some(200) {
                if let Some(map) = reply.schema.as_mut().and_then(|s| s.as_object_mut()) {
                    map.shift_remove("nullable");
                }
            }
        }
        record.reply(
            Some(status),
            Some("application/json".to_owned()),
            Some(body),
        );
    }

    // ----- Logins -----

    fn pyramid_session(&self) -> Option<String> {
        let factory = self.shared.borrow().get("pyramid:session").cloned()?;
        let name = named(&factory, "cookie_name").and_then(|n| n.as_str());
        Some(name.unwrap_or_else(|| "session".to_owned()))
    }

    /// Whether a view may only be called by some.
    fn pyramid_permission(&self, options: &Val, policies: &[Auth], way: &mut Way) {
        let stated = options
            .entry("permission")
            .filter(|p| !matches!(p, Val::Nothing | Val::Null))
            .or_else(|| self.shared.borrow().get("pyramid:permission").cloned());
        let Some(permission) = stated else { return };
        let free = permission
            .ext_name()
            .is_some_and(|(_, n)| last(&n) == "NO_PERMISSION_REQUIRED")
            || permission.as_str().as_deref() == Some("__no_permission_required__");
        if free || self.everyone_may(options, &permission) {
            return;
        }
        way.add(if policies.is_empty() {
            Auth::Unknown
        } else {
            alternatives(policies.to_vec())
        });
    }

    /// Whether the list of the context gives a permission to everyone.
    fn everyone_may(&self, options: &Val, permission: &Val) -> bool {
        let factory = options
            .entry("%factory")
            .or_else(|| options.entry("factory"))
            .or_else(|| self.shared.borrow().get("pyramid:root").cloned());
        // The object itself is asked first, then those above it.
        let line = options.entry("%line").map(|l| l.items());
        let line = line.unwrap_or_else(|| factory.into_iter().collect());
        line.iter()
            .filter_map(|one| self.class_of(one))
            .find_map(|class| self.class_lets_in(&class, permission))
            == Some(true)
    }

    /// What the list of one class says about everyone and a permission.
    fn class_lets_in(&self, class: &Rc<Class>, permission: &Val) -> Option<bool> {
        let list = match class.find_fixed("__acl__") {
            Some(list) => list,
            None => {
                let mut made = Val::Nothing;
                if class.find_method("__acl__").is_some() {
                    self.recorded(|| {
                        made = self.call_method(
                            &self.stand_in(class),
                            "__acl__",
                            Given::default(),
                            None,
                        );
                    });
                }
                made
            }
        };
        let word = |val: &Val| {
            val.ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_default()
        };
        for entry in list.items() {
            let parts = entry.items();
            let [action, who, what] = parts.as_slice() else {
                continue;
            };
            let everyone =
                word(who) == "Everyone" || who.as_str().as_deref() == Some("system.Everyone");
            let covers = word(what) == "ALL_PERMISSIONS"
                || what
                    .items()
                    .iter()
                    .any(|w| w.as_str().is_some() && w.as_str() == permission.as_str());
            if everyone && covers {
                // The first entry that fits decides.
                return Some(
                    word(action) == "Allow" || action.as_str().as_deref() == Some("Allow"),
                );
            }
        }
        None
    }

    /// Where a policy finds out who is calling.
    fn pyramid_policy(&self, policy: &Val) -> Auth {
        if let Some((_, word)) = called(policy) {
            let cookie = |default: &str| {
                let name = named(policy, "cookie_name").and_then(|n| n.as_str());
                any(
                    &[Scheme::Cookie(name.unwrap_or_else(|| default.to_owned()))],
                    false,
                )
            };
            return match word.as_str() {
                "AuthTktAuthenticationPolicy" | "AuthTktCookieHelper" => cookie("auth_tkt"),
                "SessionAuthenticationPolicy" | "SessionAuthenticationHelper" => any(
                    &[Scheme::Cookie(
                        self.pyramid_session()
                            .unwrap_or_else(|| "session".to_owned()),
                    )],
                    false,
                ),
                "BasicAuthAuthenticationPolicy" => any(&[Scheme::Basic], false),
                "JWTAuthenticationPolicy" => {
                    match named(policy, "http_header").and_then(|h| h.as_str()) {
                        Some(name) if !name.eq_ignore_ascii_case("authorization") => {
                            any(&[Scheme::Header(name)], false)
                        }
                        _ => any(&[Scheme::Bearer], false),
                    }
                }
                "JWTCookieAuthenticationPolicy" => cookie("Authorization"),
                "MultiAuthenticationPolicy" => {
                    let list = policy
                        .as_call()
                        .and_then(|(_, args, _)| args.first().cloned());
                    let list = list.map(|l| l.items()).unwrap_or_default();
                    alternatives(list.iter().map(|p| self.pyramid_policy(p)).collect())
                }
                _ => Auth::Unknown,
            };
        }
        let Some(class) = self.class_of(policy) else {
            return Auth::Unknown;
        };
        let owner = match policy {
            Val::Inst(_) => policy.clone(),
            _ => self.stand_in(&class),
        };
        // self.helper = AuthTktCookieHelper(...)
        if let Val::Inst(inst) = &owner {
            let props = inst.props.borrow().clone();
            for (_, val) in &props {
                if called(val).is_some_and(|(p, n)| p == "pyramid" && n.ends_with("Helper")) {
                    return self.pyramid_policy(val);
                }
            }
        }
        for name in [
            "identity",
            "authenticated_userid",
            "unauthenticated_userid",
            "effective_principals",
            "callback",
        ] {
            if class.find_method(name).is_none() {
                continue;
            }
            let mut record = self.recorded(|| {
                let request = Val::http(Http::Request("pyramid"));
                self.call_method(&owner, name, Given::of(vec![request]), None);
            });
            record.denies = true;
            let mut own = Way {
                session: self.pyramid_session(),
                ..Way::default()
            };
            own.follow(record, name, false);
            if let Some(auth @ Auth::Schemes { .. }) = own.auth {
                return auth;
            }
        }
        for (pkg, name) in class.outside_bases() {
            if name.contains("AuthenticationPolicy") {
                let made = Val::call(
                    Val::ext(&pkg, &[name.as_str()]),
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                return self.pyramid_policy(&made);
            }
        }
        Auth::Unknown
    }
}

impl Py {
    /// Note a place in the code that needs no operation of its own.
    pub fn known_place(&self, place: &(String, u32)) {
        let entry = Val::list(vec![Val::str(&place.0), Val::Int(i64::from(place.1))]);
        self.collect(KNOWN, entry);
    }

    pub fn known_places(&self) -> Vec<(String, u32)> {
        let line = |v: &Val| v.as_int().and_then(|l| u32::try_from(l).ok());
        self.shared_items(KNOWN)
            .iter()
            .filter_map(|e| Some((e.items().first()?.as_str()?, line(e.items().get(1)?)?)))
            .collect()
    }

    /// Views of one route that a predicate tells apart are one operation.
    pub fn merge_views(&self, ops: &mut Vec<Op>) {
        let mut out: Vec<Op> = Vec::new();
        for op in std::mem::take(ops) {
            let same = |o: &&mut Op| {
                o.framework == "pyramid"
                    && op.framework == "pyramid"
                    && o.method == op.method
                    && o.path == op.path
                    && o.host == op.host
                    && o.patterns == op.patterns
            };
            match out.iter_mut().find(same) {
                Some(known) => {
                    self.known_place(&(op.file.clone(), op.line));
                    merge_op(known, op);
                }
                None => out.push(op),
            }
        }
        *ops = out;
    }
}

fn merge_op(known: &mut Op, more: Op) {
    for param in &mut known.params {
        let there = more
            .params
            .iter()
            .any(|p| p.place == param.place && p.name == param.name && p.required);
        param.required &= there;
    }
    for mut param in more.params {
        if !known
            .params
            .iter()
            .any(|p| p.place == param.place && p.name == param.name)
        {
            param.required = false;
            known.params.push(param);
        }
    }
    known.params.sort_by_key(|p| p.place);
    known.request = match (std::mem::take(&mut known.request), more.request) {
        (Request::None, Request::None) => Request::None,
        (Request::Unknown, _) | (_, Request::Unknown) => Request::Unknown,
        (Request::None, Request::Bodies { bodies, .. })
        | (Request::Bodies { bodies, .. }, Request::None) => Request::Bodies {
            bodies,
            required: false,
        },
        (
            Request::Bodies {
                mut bodies,
                required,
            },
            Request::Bodies {
                bodies: others,
                required: too,
            },
        ) => {
            for body in others {
                match bodies.iter_mut().find(|b| b.mime == body.mime) {
                    Some(b) => b.schema = any_of(vec![b.schema.take(), body.schema]),
                    None => bodies.push(body),
                }
            }
            Request::Bodies {
                bodies,
                required: required && too,
            }
        }
    };
    let mut replies = std::mem::take(&mut known.replies);
    replies.extend(more.replies);
    known.replies = merge_replies(replies);
    if format!("{:?}", known.auth) != format!("{:?}", more.auth) {
        known.auth = alternatives(vec![known.auth.clone(), more.auth]);
    }
    for note in more.notes {
        if !known.notes.contains(&note) {
            known.notes.push(note);
        }
    }
}

fn view_of(target: &Val, class: Option<&Rc<Class>>) -> Val {
    // A decorator sees the function before it is a method.
    let method = match (target, class) {
        (Val::Func(func), Some(class)) => class
            .methods
            .borrow()
            .iter()
            .find(|(_, f)| f.nd.id() == func.nd.id())
            .map(|(_, f)| Val::Func(Rc::clone(f))),
        _ => None,
    };
    let mut items = vec![(
        "%target".to_owned(),
        method.unwrap_or_else(|| target.clone()),
    )];
    if let Some(class) = class {
        items.push(("%class".to_owned(), Val::Class(Rc::clone(class))));
    }
    Val::map(items)
}

pub(super) fn place_of(route: &Val) -> (String, u32) {
    place_at(route, "file", "line")
}

pub(super) fn place_at(route: &Val, file: &str, line: &str) -> (String, u32) {
    (
        route
            .entry(file)
            .and_then(|f| f.as_str())
            .unwrap_or_default(),
        route
            .entry(line)
            .and_then(|l| l.as_int())
            .and_then(|l| u32::try_from(l).ok())
            .unwrap_or(0),
    )
}
