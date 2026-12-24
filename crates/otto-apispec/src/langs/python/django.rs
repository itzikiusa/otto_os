//! Django's URL configuration, class-based views and REST framework.

use std::rc::Rc;

use serde_json::{json, Value};

use super::eval::written;
use super::interp::{Given, Py};
use super::paths::{self, Dialect};
use super::replies::reply;
use super::routers::{method_list, static_files, verb};
use super::types::{called, last};
use crate::ast::Nd;
use crate::langs::script::graph::{Entry, Mount, Router};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Func, Slot, Val};
use crate::model::{is_unknown_schema, object_schema};

/// Actions of view sets, with the method a router gives them.
const LIST_ACTIONS: &[(&str, &str)] = &[("get", "list"), ("post", "create")];
const DETAIL_ACTIONS: &[(&str, &str)] = &[
    ("get", "retrieve"),
    ("put", "update"),
    ("patch", "partial_update"),
    ("delete", "destroy"),
];

/// The actions and methods a class of REST framework brings along.
fn library_actions(pkg: &str, name: &str) -> &'static [&'static str] {
    // Django has every page once more without its template.
    let name = if pkg == "django" {
        name.strip_prefix("Base").unwrap_or(name)
    } else {
        name
    };
    match pkg {
        "django" | "rest_framework" | "rest_framework_simplejwt" => {}
        "registration" | "django_registration" => {
            return match name {
                "RegistrationView" => &["get:page", "post:form"],
                "ActivationView" => &["get:page"],
                _ => &[],
            }
        }
        "knox" => {
            return if matches!(name, "LoginView" | "LogoutView" | "LogoutAllView") {
                &["post:token"]
            } else {
                &[]
            }
        }
        "dj_rest_auth" | "rest_auth" => {
            return match name {
                "LoginView"
                | "PasswordResetView"
                | "PasswordResetConfirmView"
                | "PasswordChangeView"
                | "RegisterView"
                | "VerifyEmailView"
                | "ResendEmailVerificationView"
                | "SocialLoginView"
                | "SocialConnectView" => &["post:token"],
                "LogoutView" => &["get:token", "post:token"],
                "UserDetailsView" => &["get:retrieve", "put:update", "patch:partial_update"],
                _ => &[],
            }
        }
        _ => return &[],
    }
    match name {
        "ModelViewSet" => &[
            "list",
            "create",
            "retrieve",
            "update",
            "partial_update",
            "destroy",
        ],
        "ReadOnlyModelViewSet" => &["list", "retrieve"],
        "ListModelMixin" => &["list"],
        "CreateModelMixin" => &["create"],
        "RetrieveModelMixin" => &["retrieve"],
        "UpdateModelMixin" => &["update", "partial_update"],
        "DestroyModelMixin" => &["destroy"],
        "ListAPIView" => &["get:list"],
        "CreateAPIView" => &["post:create"],
        "RetrieveAPIView" => &["get:retrieve"],
        "UpdateAPIView" => &["put:update", "patch:partial_update"],
        "DestroyAPIView" => &["delete:destroy"],
        "ListCreateAPIView" => &["get:list", "post:create"],
        "RetrieveUpdateAPIView" => &["get:retrieve", "put:update", "patch:partial_update"],
        "RetrieveDestroyAPIView" => &["get:retrieve", "delete:destroy"],
        "RetrieveUpdateDestroyAPIView" => &[
            "get:retrieve",
            "put:update",
            "patch:partial_update",
            "delete:destroy",
        ],
        // Pages of Django itself
        "TemplateView" | "ListView" | "DetailView" | "ArchiveIndexView" | "YearArchiveView"
        | "MonthArchiveView" | "WeekArchiveView" | "DayArchiveView" | "DateDetailView"
        | "DateListView" | "TodayArchiveView" | "JavaScriptCatalog" | "JSONCatalog" => {
            &["get:page"]
        }
        // Whoever puts a form sends it like the others: put() calls post().
        "FormView"
        | "CreateView"
        | "UpdateView"
        | "ProcessFormView"
        | "LoginView"
        | "PasswordChangeView"
        | "PasswordResetView"
        | "PasswordResetConfirmView" => &["get:page", "post:form", "put:form"],
        "DeleteView" => &["get:page", "post:form", "delete:form"],
        "DeletionMixin" => &["post:form", "delete:form"],
        "ObtainAuthToken"
        | "TokenViewBase"
        | "TokenObtainPairView"
        | "TokenRefreshView"
        | "TokenVerifyView"
        | "TokenBlacklistView"
        | "TokenObtainSlidingView"
        | "TokenRefreshSlidingView" => &["post:token"],
        "RedirectView" => &[
            "get:redirect",
            "post:redirect",
            "put:redirect",
            "patch:redirect",
            "delete:redirect",
        ],
        "LogoutView" => &["post:redirect"],
        "PasswordChangeDoneView" | "PasswordResetDoneView" | "PasswordResetCompleteView" => {
            &["get:page"]
        }
        _ => &[],
    }
}

/// Languages the same pages are listed for one by one.
const MOST_LANGUAGES: usize = 3;

/// Path pattern, actions by method and settings of a route.
type RouteOf = (String, Vec<(String, String)>, Val);

/// Whether it is for one item, its path, actions by method and settings.
type ExtraOf = (bool, String, Vec<(String, String)>, Val);

/// The object a view runs on, its class, the action and the function for it.
type ViewPart = (Val, Rc<Class>, String, Option<Rc<Func>>);

impl Py {
    /// The settings module of a Django project.
    pub fn django_setting(&self, name: &str) -> Option<Val> {
        let settings = self.shared.borrow().get("django:settings").cloned()?;
        let Val::Module(id) = settings else {
            return None;
        };
        self.module_name(id, name)
    }

    /// Find the settings and the URL configuration they name.
    pub fn django_start(&self) {
        let files: Vec<String> = self
            .project
            .sources
            .texts
            .iter()
            .filter(|(_, t)| t.contains("ROOT_URLCONF"))
            .map(|(p, _)| p.clone())
            .collect();
        let mut roots: Vec<usize> = Vec::new();
        // The shortest name is the settings the others are built on.
        let mut files = files;
        files.sort_by_key(|f| (f.contains("local") || f.contains("test"), f.len()));
        for rel in files {
            let Some(module) = self.load(&rel) else {
                continue;
            };
            let Some(name) = module.scope.get("ROOT_URLCONF").and_then(|v| v.as_str()) else {
                continue;
            };
            self.shared
                .borrow_mut()
                .entry("django:settings".to_owned())
                .or_insert(Val::Module(module.id));
            let near = crate::langs::script::dir_of(crate::langs::script::dir_of(&rel)).to_owned();
            let from = if near.is_empty() {
                rel.clone()
            } else {
                format!("{near}/x.py")
            };
            let found = match self.project.resolve(&name, 0, &from) {
                super::project::Target::File(rel) => self.load(&rel).map(|m| m.id),
                _ => match self.dotted(&name) {
                    Some(Val::Module(id)) => Some(id),
                    _ => None,
                },
            };
            match found {
                Some(id) if !roots.contains(&id) => {
                    roots.push(id);
                    self.django_root(id);
                }
                Some(_) => {}
                None => self.look_at(
                    &rel,
                    1,
                    &name,
                    "The URL configuration named here was not found.",
                ),
            }
        }
    }

    pub fn django_root(&self, id: usize) {
        let module = self.module_at(id);
        let router = self.new_router("django", true, Ok("/".to_owned()), None, Some(&module.root));
        self.shared
            .borrow_mut()
            .insert(format!("django:used:{id}"), Val::Bool(true));
        for name in self
            .django_setting("MIDDLEWARE")
            .map(|m| m.items())
            .unwrap_or_default()
        {
            let Some(name) = name.as_str() else { continue };
            if name.starts_with("django.") {
                continue;
            }
            if let Some(found @ (Val::Class(_) | Val::Func(_))) = self.dotted(&name) {
                self.add_use(&router, Val::map(vec![("%middleware".to_owned(), found)]));
            }
        }
        match module.scope.get("urlpatterns") {
            Some(list) => self.add_urls(&router, &list, &module.root, &[]),
            None => self.look_at(
                &module.rel,
                1,
                "urlpatterns",
                "No urlpatterns were found in this URL configuration.",
            ),
        }
        // With DEBUG on Django shows pages of its own for these two.
        let debug = self.django_setting("DEBUG").and_then(|d| d.as_bool()) == Some(true);
        for (name, status) in [
            ("handler404", 404),
            ("handler403", 403),
            ("handler400", 400),
        ] {
            if debug && status != 403 {
                continue;
            }
            let handler = module.scope.get(name).map(|h| match &h {
                Val::Str(text) => self.dotted(text).unwrap_or(h),
                _ => h,
            });
            if let Some(handler) = handler {
                self.failures.borrow_mut().push((Val::Int(status), handler));
            }
        }
    }

    /// A list of URLs and something that could not be read: the list goes on, and a
    /// person is shown the other part.
    pub fn with_unread(&self, left: &Val, right: &Val, nd: &Nd) -> Option<Val> {
        let urls = |val: &Val| match val {
            Val::List(items) => {
                let items = items.borrow();
                let one = |i: &Val| {
                    i.as_router().is_some()
                        || ["%url", "%include", "%unread"]
                            .iter()
                            .any(|k| i.entry(k).is_some())
                };
                let file = || self.project.sources.text(&nd.f.rel).unwrap_or_default();
                items.iter().any(one) || items.is_empty() && file().contains("urlpatterns")
            }
            _ => false,
        };
        let (list, other, first) = match (urls(left), urls(right)) {
            (true, false) => (left, right, true),
            (false, true) => (right, left, false),
            _ => return None,
        };
        if self.following() || matches!(other, Val::List(_)) {
            return None;
        }
        let mut items = list.items();
        let part = if let Some(router) = self.as_router(other) {
            Val::Router(router)
        } else {
            Val::map(vec![
                ("%unread".to_owned(), Val::str(written(other))),
                ("%file".to_owned(), Val::str(&nd.f.rel)),
                ("%line".to_owned(), Val::Int(i64::from(nd.line()))),
            ])
        };
        let at = if first { items.len() } else { 0 };
        items.insert(at, part);
        Some(Val::list(items))
    }

    /// The object of an application's AppConfig, by its label.
    pub fn app_config(&self, label: &str) -> Option<Val> {
        let key = format!("django:app:{label}");
        if let Some(known) = self.shared.borrow().get(&key).cloned() {
            return Some(known);
        }
        let apps = self.django_setting("INSTALLED_APPS")?.items();
        for name in apps.iter().filter_map(Val::as_str) {
            let class = match self.dotted(&name) {
                Some(Val::Class(class)) => Some(class),
                _ => match self.dotted(&format!("{name}.apps")) {
                    Some(Val::Module(id)) => {
                        let module = self.module_at(id);
                        let vars = module.scope.vars.borrow();
                        let own = vars.values().filter_map(|v| match v {
                            Val::Class(class) if class.module == id => Some(Rc::clone(class)),
                            _ => None,
                        });
                        own.filter(|c| c.find_fixed("name").is_some())
                            .min_by_key(|c| c.nd.line())
                    }
                    _ => None,
                },
            };
            let Some(class) = class else { continue };
            let text = |key: &str| class.find_fixed(key).and_then(|v| v.as_str());
            let last = text("name").and_then(|n| n.rsplit('.').next().map(str::to_owned));
            if text("label").or(last).as_deref() != Some(label) {
                continue;
            }
            let made = self.stand_in(&class);
            self.shared.borrow_mut().insert(key, made.clone());
            if class.find_method("ready").is_some() {
                self.call_method(&made, "ready", Given::default(), None);
            }
            return Some(made);
        }
        None
    }

    fn add_urls(&self, router: &Rc<Router>, list: &Val, at: &Nd, extra: &[(String, Val)]) {
        match list {
            Val::Router(_) => self.add_url(router, list, at, extra),
            _ => match self.known_items(list) {
                Some(items) => {
                    for one in items {
                        self.add_url(router, &one, at, extra);
                    }
                }
                None => self.look(at, "The list of URLs could not be read."),
            },
        }
    }

    /// Add what path() made, with values that lists around it give its view.
    pub fn add_url(&self, router: &Rc<Router>, val: &Val, at: &Nd, extra: &[(String, Val)]) {
        if let Some(child) = self.as_router(val) {
            self.mount(
                router,
                Ok(String::new()),
                &Val::Router(child),
                None,
                Some(at),
            );
            return;
        }
        if let Val::List(_) = val {
            self.add_urls(router, val, at, extra);
            return;
        }
        if let Some(text) = val.entry("%unread").and_then(|t| t.as_str()) {
            let (file, line) = super::pyramid::place_at(val, "%file", "%line");
            self.look_at(&file, line, &text, "These URLs could not be read.");
            return;
        }
        // An object of a class that extends URLResolver or URLPattern.
        let base = val.entry("%base").filter(|b| b.entry("%url").is_some());
        if let Some(base) = base {
            self.add_url(router, &base, at, extra);
            return;
        }
        let Some(url) = val.entry("%url") else {
            self.look_at(
                &at.f.rel,
                at.line(),
                &written(val),
                "This URL could not be read.",
            );
            return;
        };
        let place = (
            val.entry("%file")
                .and_then(|f| f.as_str())
                .unwrap_or_default(),
            val.entry("%line")
                .and_then(|l| l.as_int())
                .and_then(|l| u32::try_from(l).ok())
                .unwrap_or(0),
        );
        let view = val.entry("%view").unwrap_or(Val::Nothing);
        let regex = val.entry("%regex").and_then(|r| r.as_bool()) == Some(true);
        // login_required(view) is routed like the view.
        let inner = self.wrapped_view(&view).unwrap_or_else(|| view.clone());
        let mut extra = extra.to_vec();
        for (name, val) in val
            .entry("%kwargs")
            .map(|k| k.entries())
            .unwrap_or_default()
        {
            extra.retain(|(n, _)| *n != name);
            extra.push((name, val));
        }
        let names: Vec<String> = self
            .view_params(&inner)
            .into_iter()
            .filter(|n| extra.iter().all(|(e, _)| e != n))
            .collect();
        let forms = match self.path_text(&url) {
            Ok(text) => {
                let dialect = if regex {
                    Dialect::Regex
                } else {
                    Dialect::Angle
                };
                match paths::forms(dialect, &text, &names) {
                    Ok(mut forms) => {
                        for remark in self.own_converters("django", dialect, &text, &mut forms) {
                            self.notes.borrow_mut().insert(remark);
                        }
                        forms
                    }
                    Err(why) => {
                        self.look_at(&place.0, place.1, &text, &why);
                        return;
                    }
                }
            }
            Err(code) => {
                self.look_at(
                    &place.0,
                    place.1,
                    &code,
                    "The path is only known at run time.",
                );
                return;
            }
        };
        let include = view.entry("%include");
        let nested = self.as_router(&view);
        if include.is_some() || nested.is_some() {
            let child = match (&include, nested) {
                (_, Some(child)) => child,
                (Some(list), None) => {
                    // Without a place: at the place of the site it would look like a
                    // second reading of the site.
                    let child = self.new_router("django", false, Ok(String::new()), None, None);
                    self.add_urls(&child, list, at, &extra);
                    child
                }
                _ => return,
            };
            child.data.borrow_mut().mounted = true;
            for form in forms {
                router.push(Entry::Mount(Rc::new(Mount {
                    path: Ok(form.path.clone()),
                    child: Rc::clone(&child),
                    handlers: Vec::new(),
                    options: Some(Self::with_texts(
                        self.types_option(&form.types),
                        regex,
                        &form.path,
                    )),
                    limit: None,
                })));
            }
            self.registered(None);
            return;
        }
        if view
            .origin()
            .is_some_and(|(p, n)| p == "django" && n.contains("admin"))
        {
            let path = forms.first().map(|f| f.path.clone()).unwrap_or_default();
            self.notes.borrow_mut().insert(format!(
                "/{path} holds the pages of the Django admin, which are not listed one by one ({}:{}).",
                place.0, place.1
            ));
            return;
        }
        let Some(methods) = self
            .outer_methods(&view)
            .or_else(|| self.view_methods(&inner))
        else {
            let path = forms.first().map(|f| f.path.clone()).unwrap_or_default();
            self.look_at(
                &place.0,
                place.1,
                &format!("/{path} {}", written(&view)),
                "The view of this URL could not be followed.",
            );
            return;
        };
        let framework_drf = self.is_rest_view(&inner);
        for form in forms {
            let mut options =
                Self::with_texts(self.types_option(&form.types), regex, &form.path).entries();
            options.push(("%drf".to_owned(), Val::Bool(framework_drf)));
            if !extra.is_empty() {
                options.push(("%kwargs".to_owned(), Val::map(extra.clone())));
            }
            self.put_route(
                router,
                methods.clone(),
                Ok(form.path),
                view.clone(),
                Some(Val::map(options)),
                place.clone(),
                false,
            );
        }
    }

    /// The view inside login_required(view), cache_page(60)(view) and the like.
    fn wrapped_view(&self, view: &Val) -> Option<Val> {
        let (_, args, _) = view.as_call()?;
        args.iter().find_map(|arg| match arg {
            Val::Func(_) | Val::Inst(_) => Some(arg.clone()),
            Val::Map(_) if arg.entry("%view").is_some() => Some(arg.clone()),
            _ if arg.ext_name().is_some_and(|(_, n)| n.ends_with(".as_view")) => Some(arg.clone()),
            _ if arg.as_call().is_some_and(|(of, ..)| {
                of.ext_name().is_some_and(|(_, n)| n.ends_with(".as_view"))
            }) =>
            {
                Some(arg.clone())
            }
            _ => self.wrapped_view(arg),
        })
    }

    /// Methods that a decorator around a view leaves: require_POST(view).
    fn outer_methods(&self, view: &Val) -> Option<Vec<String>> {
        let (of, args, _) = view.as_call()?;
        let word = |v: &Val| v.ext_name().map(|(_, n)| last(&n).to_owned());
        match word(of).as_deref() {
            Some("require_GET" | "require_safe") => return Some(vec!["GET".to_owned()]),
            Some("require_POST") => return Some(vec!["POST".to_owned()]),
            _ => {}
        }
        if let Some((inner, list, _)) = of.as_call() {
            if word(inner).as_deref() == Some("require_http_methods") {
                return list.first().map(method_list);
            }
        }
        args.iter().find_map(|a| self.outer_methods(a))
    }

    /// Methods a view allows by itself: HttpResponseNotAllowed(["GET", "POST"]).
    fn allowed_in(&self, func: &Rc<Func>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for call in func.nd.all("call") {
            if !call
                .field_text("function")
                .ends_with("HttpResponseNotAllowed")
            {
                continue;
            }
            let list = call
                .field("arguments")
                .and_then(|a| a.kids().first().cloned());
            let Some(list) = list.map(|l| self.apart(|| self.eval(&l, &func.scope))) else {
                continue;
            };
            for method in method_list(&list) {
                if !out.contains(&method) {
                    out.push(method);
                }
            }
        }
        out
    }

    /// A regular expression only checks what it finds: a view gets it as text.
    fn with_texts(options: Val, regex: bool, path: &str) -> Val {
        let mut options = options.entries();
        if regex {
            let names = super::ops::names_of(path).iter().map(Val::str).collect();
            options.push(("%texts".to_owned(), Val::list(names)));
        }
        Val::map(options)
    }

    pub fn types_option(&self, types: &[(String, Value)]) -> Val {
        let mut items = Vec::new();
        for (name, schema) in types {
            // A converter of the project says its type by its pattern.
            items.push((name.clone(), Val::shaped(schema.clone())));
        }
        Val::map(vec![("%types".to_owned(), Val::map(items))])
    }

    /// Parameter names of a view, for groups without a name.
    fn view_params(&self, view: &Val) -> Vec<String> {
        let func = match view {
            Val::Func(func) => Some(Rc::clone(func)),
            _ => match view.entry("%view") {
                Some(Val::Class(class)) => self.verbs_of(&class).into_iter().next().map(|(_, f)| f),
                _ => None,
            },
        };
        func.map(|f| {
            self.params_of(&f.nd)
                .into_iter()
                .map(|p| p.name)
                .filter(|n| n != "self" && n != "request")
                .collect()
        })
        .unwrap_or_default()
    }

    pub fn is_rest_view(&self, view: &Val) -> bool {
        match view {
            Val::Func(func) => func.decorators.iter().any(|(d, _)| {
                called(d).is_some_and(|(p, n)| p == "rest_framework" && n == "api_view")
            }),
            _ => match view.entry("%view") {
                Some(Val::Class(class)) => super::request::view_family(&class) == Some("drf"),
                _ => view
                    .origin()
                    .is_some_and(|(p, _)| p.starts_with("rest_framework")),
            },
        }
    }

    /// The methods a view answers. None when the view is not known.
    fn view_methods(&self, view: &Val) -> Option<Vec<String>> {
        // as_view(http_method_names=["get"])
        let given = view
            .entry("%given")
            .and_then(|g| g.entry("http_method_names"));
        if let Some(actions) = view.entry("%actions") {
            let mut methods: Vec<String> = actions
                .entries()
                .iter()
                .map(|(m, _)| m.to_uppercase())
                .collect();
            let class = view.entry("%view").and_then(|v| self.class_of(&v));
            let names = given.or_else(|| class?.find_fixed("http_method_names"));
            if let Some(allowed) = names.map(|n| method_list(&n)) {
                methods.retain(|m| allowed.contains(m));
            }
            return Some(methods);
        }
        match view {
            Val::Func(func) => {
                for (dec, _) in &func.decorators {
                    let word = called(dec)
                        .map(|(_, n)| n)
                        .or_else(|| dec.ext_name().map(|(_, n)| last(&n).to_owned()))
                        .unwrap_or_default();
                    let first = dec.as_call().and_then(|(_, a, named)| {
                        a.first().cloned().or_else(|| {
                            named
                                .iter()
                                .find(|(k, _)| k == "http_method_names")
                                .map(|(_, v)| v.clone())
                        })
                    });
                    match word.as_str() {
                        "api_view" | "require_http_methods" => {
                            let list = first.map(|f| method_list(&f)).unwrap_or_default();
                            return Some(if list.is_empty() {
                                vec!["GET".to_owned()]
                            } else {
                                list
                            });
                        }
                        "require_GET" | "require_safe" => return Some(vec!["GET".to_owned()]),
                        "require_POST" => return Some(vec!["POST".to_owned()]),
                        _ => {}
                    }
                }
                let allowed = self.allowed_in(func);
                Some(if allowed.is_empty() {
                    vec!["ANY".to_owned()]
                } else {
                    allowed
                })
            }
            _ => {
                if let Some(Val::Class(class)) = view.entry("%view") {
                    let mut out: Vec<String> =
                        self.verbs_of(&class).into_iter().map(|(m, _)| m).collect();
                    for (method, _) in self.library_verbs(&class) {
                        if !out.contains(&method) {
                            out.push(method);
                        }
                    }
                    if let Some(allowed) = given.or_else(|| class.find_fixed("http_method_names")) {
                        let allowed = method_list(&allowed);
                        out.retain(|m| allowed.contains(m));
                    }
                    if out.is_empty() {
                        // A dispatch of its own takes everything.
                        return class
                            .find_method("dispatch")
                            .map(|_| vec!["ANY".to_owned()]);
                    }
                    return Some(out);
                }
                if let Val::Inst(_) = view {
                    // An object that is called takes every request, as a feed does.
                    return Some(vec!["ANY".to_owned()]);
                }
                let name = self.library_view(view)?;
                let (pkg, path) = view.origin()?;
                match name.as_str() {
                    "obtain_auth_token" | "token_obtain_pair" | "token_refresh"
                    | "token_verify" => Some(vec!["POST".to_owned()]),
                    "serve" => Some(vec!["GET".to_owned()]),
                    other if other.starts_with("Spectacular") || other.contains("schema_view") => {
                        Some(vec!["GET".to_owned()])
                    }
                    other => {
                        let plain =
                            view.as_call().is_none() && other.starts_with(char::is_lowercase);
                        if pkg == "django" && plain && path.contains("views.") {
                            // Functions such as sitemap() and set_language()
                            return Some(vec!["ANY".to_owned()]);
                        }
                        let list: Vec<String> = library_actions(pkg, other)
                            .iter()
                            .filter_map(|a| verb(a.split(':').next()?))
                            .collect();
                        (!list.is_empty()).then_some(list)
                    }
                }
            }
        }
    }

    /// The name of a view that comes with a library.
    pub fn library_view(&self, view: &Val) -> Option<String> {
        if is_file_view(view) {
            return Some("serve".to_owned());
        }
        let name = match view.as_call() {
            Some((of, _, _)) => of.ext_name()?.1,
            None => view.ext_name()?.1,
        };
        let name = name.strip_suffix(".as_view").unwrap_or(&name);
        Some(last(name).to_owned())
    }

    /// Methods that library bases of a view class bring, with their action.
    pub fn library_verbs(&self, class: &Rc<Class>) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (pkg, name) in class.outside_bases() {
            for one in library_actions(&pkg, last(&name)) {
                if let Some((method, action)) = one.split_once(':') {
                    out.push((method.to_uppercase(), action.to_owned()));
                }
            }
        }
        out
    }

    /// Whether a view set has an action, of its own or from a mixin.
    fn has_action(&self, class: &Rc<Class>, action: &str) -> bool {
        class.find_method(action).is_some()
            || class
                .outside_bases()
                .iter()
                .any(|(p, n)| library_actions(p, last(n)).contains(&action))
    }

    /// path(), re_path(), include() and their helpers.
    pub fn django_url(&self, word: &str, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let first = given.args.first().cloned();
        let (file, line) = at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
        Some(match word {
            // patterns("app.views", (r"^x/$", "name"), url(...)) before Django 1.10:
            // the text in front belongs to every view written as text.
            "patterns" => {
                let front = given.text(0, "prefix").unwrap_or_default();
                let mut out = Vec::new();
                for one in given.args.iter().skip(1) {
                    let one = match one {
                        Val::List(parts) => {
                            let args = parts.borrow().clone();
                            let named = Vec::new();
                            self.django_url("url", &Given { args, named }, at)?
                        }
                        _ => one.clone(),
                    };
                    let view = one.entry("%view").and_then(|v| v.as_str());
                    if let (Some(name), Val::Map(map)) = (view, &one) {
                        let whole = match front.is_empty() {
                            true => name,
                            false => format!("{front}.{name}"),
                        };
                        if let Some(found) = self.dotted(&whole) {
                            map.set("%view", found);
                        }
                    }
                    out.push(one);
                }
                Val::list(out)
            }
            "path" | "re_path" | "url" => {
                let view = given.get(1, "view").unwrap_or(Val::Nothing);
                let view = match &view {
                    Val::Str(name) => self.dotted(name).unwrap_or(view),
                    // include() without a call: a list or a tuple of URLs
                    Val::List(items) => {
                        let first = named_list(&items.borrow());
                        let list = match first {
                            Some(list @ (Val::List(_) | Val::Router(_))) => list,
                            _ => view.clone(),
                        };
                        Val::map(vec![("%include".to_owned(), list)])
                    }
                    _ => view,
                };
                Val::map(vec![
                    (
                        "%url".to_owned(),
                        given
                            .get(0, "route")
                            .or_else(|| given.name("regex"))
                            .map_or(Val::Nothing, untranslated),
                    ),
                    ("%regex".to_owned(), Val::Bool(word != "path")),
                    ("%view".to_owned(), view),
                    (
                        "%kwargs".to_owned(),
                        given.get(2, "kwargs").unwrap_or(Val::Nothing),
                    ),
                    ("%file".to_owned(), Val::str(file)),
                    ("%line".to_owned(), Val::Int(i64::from(line))),
                ])
            }
            // What path() and include() are made of, written out by hand.
            "RoutePattern" | "RegexPattern" => Val::map(vec![
                ("%pattern".to_owned(), first?),
                ("%regex".to_owned(), Val::Bool(word == "RegexPattern")),
            ]),
            "URLResolver" | "URLPattern" => {
                let pattern = given.get(0, "pattern")?;
                let route = pattern.entry("%pattern")?;
                let regex = pattern.entry("%regex").and_then(|r| r.as_bool()) == Some(true);
                let view = if word == "URLResolver" {
                    let args = vec![given.get(1, "urlconf_name")?];
                    let named = Vec::new();
                    self.django_url("include", &Given { args, named }, at)?
                } else {
                    given.get(1, "callback")?
                };
                let more = given.get(2, "default_kwargs");
                let more = more.or_else(|| given.name("default_args"));
                let args = vec![route, view, more.unwrap_or(Val::Nothing)];
                let named = Vec::new();
                let word = if regex { "re_path" } else { "path" };
                self.django_url(word, &Given { args, named }, at)?
            }
            "include" => {
                let mut what = first?;
                // include((patterns, 'app'), namespace='x')
                if let Val::List(items) = &what {
                    let inner = named_list(&items.borrow());
                    if let Some(
                        inner @ (Val::List(_) | Val::Router(_) | Val::Str(_) | Val::Module(_)),
                    ) = inner
                    {
                        what = inner;
                    }
                }
                if let Val::Str(name) = &what {
                    match self.dotted(name) {
                        Some(found) => what = found,
                        None => {
                            // The URLs of an installed library
                            if let Some(list) = self.library_urls(name, &file, line) {
                                return Some(Val::map(vec![("%include".to_owned(), list)]));
                            }
                            self.look_at(
                                &file,
                                line,
                                &format!("include('{name}')"),
                                "The URLs of a library are not in the repository.",
                            );
                            return Some(Val::map(vec![(
                                "%include".to_owned(),
                                Val::list(Vec::new()),
                            )]));
                        }
                    }
                }
                if let Val::Module(id) = what {
                    self.shared
                        .borrow_mut()
                        .insert(format!("django:used:{id}"), Val::Bool(true));
                    what = self.module_name(id, "urlpatterns").unwrap_or(Val::Nothing);
                }
                if let Some(router) = self.as_router(&what) {
                    return Some(Val::Router(router));
                }
                Val::map(vec![("%include".to_owned(), what)])
            }
            "static" => {
                let debug = self.django_setting("DEBUG").and_then(|d| d.as_bool());
                if debug == Some(false) {
                    return Some(Val::list(Vec::new()));
                }
                let prefix = self.path_text(&first?).ok()?;
                let made = Val::map(vec![
                    (
                        "%url".to_owned(),
                        Val::str(format!("{}<path:path>", prefix.trim_start_matches('/'))),
                    ),
                    ("%view".to_owned(), static_files()),
                    ("%file".to_owned(), Val::str(file)),
                    ("%line".to_owned(), Val::Int(i64::from(line))),
                ]);
                Val::list(vec![made])
            }
            // Files of the project, only while it is developed.
            "staticfiles_urlpatterns" => Val::list(Vec::new()),
            "i18n_patterns" => {
                let urls = Val::list(given.args.clone());
                if self.django_setting("USE_I18N").and_then(|u| u.as_bool()) == Some(false) {
                    return Some(urls);
                }
                let known: Vec<String> = self
                    .django_setting("LANGUAGES")
                    .map(|l| l.items())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|l| l.items().first()?.as_str())
                    .collect();
                let own = self
                    .django_setting("LANGUAGE_CODE")
                    .and_then(|l| l.as_str())
                    .unwrap_or_else(|| "en-us".to_owned());
                let bare = given
                    .name("prefix_default_language")
                    .and_then(|p| p.as_bool())
                    == Some(false);
                // Without a list of its own a project speaks every language of Django.
                let mut fronts: Vec<String> = known
                    .iter()
                    .filter(|c| !bare || **c != own)
                    .map(|c| format!("{c}/"))
                    .collect();
                if fronts.is_empty() || fronts.len() > MOST_LANGUAGES {
                    // The same pages in every language of Django, or of a long
                    // list: the main one stands for all.
                    self.notes.borrow_mut().insert(format!(
                        "The URLs of i18n_patterns() ({file}:{line}) exist for every language of the site; they are listed for '{own}' only."
                    ));
                    fronts = if bare {
                        Vec::new()
                    } else {
                        vec![format!("{own}/")]
                    };
                }
                if bare {
                    fronts.push(String::new());
                }
                let made = fronts.into_iter().map(|front| {
                    Val::map(vec![
                        ("%url".to_owned(), Val::str(front)),
                        (
                            "%view".to_owned(),
                            Val::map(vec![("%include".to_owned(), urls.clone())]),
                        ),
                        ("%file".to_owned(), Val::str(&file)),
                        ("%line".to_owned(), Val::Int(i64::from(line))),
                    ])
                });
                Val::list(made.collect())
            }
            "register_converter" => {
                if let (Some(Val::Class(class)), Some(name)) = (first, given.text(1, "type_name")) {
                    self.keep_converter("django", &name, Val::Class(class));
                }
                Val::Null
            }
            _ => return None,
        })
    }

    // ----- Routers of REST framework -----

    pub fn drf_router(&self, word: &str, given: &Given, at: Option<&Nd>) -> Val {
        let router = self.new_router("drf", false, Ok(String::new()), Some(given.table()), at);
        router.set_prop("registry", Val::list(Vec::new()));
        if word.starts_with("Nested") {
            // Routes below one item of another router
            if let (Some(parent), Some(prefix)) = (
                given
                    .get(0, "parent_router")
                    .and_then(|p| self.as_router(&p)),
                given.text(1, "parent_prefix"),
            ) {
                let lookup = given
                    .get(2, "lookup")
                    .and_then(|l| l.as_str())
                    .unwrap_or_else(|| "nested".to_owned());
                let field = parent
                    .prop("registry")
                    .map(|r| r.items())
                    .unwrap_or_default()
                    .iter()
                    .find(|e| e.items().first().and_then(Val::as_str).as_deref() == Some(&prefix))
                    .and_then(|e| match e.items().get(1) {
                        Some(Val::Class(class)) => class.find_fixed("lookup_field")?.as_str(),
                        _ => None,
                    })
                    .unwrap_or_else(|| "pk".to_owned());
                let base = parent
                    .prop("%base")
                    .and_then(|b| b.as_str())
                    .unwrap_or_default();
                router.set_prop(
                    "%base",
                    Val::str(format!("{base}{prefix}/(?P<{lookup}_{field}>[^/.]+)/")),
                );
            }
        }
        Val::Router(router)
    }

    pub fn drf_call(
        &self,
        router: &Rc<Router>,
        name: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        match name {
            "register" => {
                let (file, line) =
                    at.map_or_else(|| (String::new(), 0), |n| (n.f.rel.clone(), n.line()));
                let prefix = given.get(0, "prefix").unwrap_or(Val::Nothing);
                let view = given.get(1, "viewset").unwrap_or(Val::Nothing);
                let entry = Val::list(vec![
                    prefix.clone(),
                    view,
                    Val::str(file),
                    Val::Int(i64::from(line)),
                ]);
                if let Some(Val::List(list)) = router.prop("registry") {
                    list.borrow_mut().push(entry);
                }
                self.registered(at);
                // Chained by rest_framework_extensions
                Some(Val::Router(Rc::clone(router)))
            }
            "get_urls" => Some(Val::Router(Rc::clone(router))),
            // urls = router.urls; urls.append(path(...))
            "append" | "extend" | "insert" => {
                let more = given.args.last()?;
                match name {
                    "extend" => self.add_urls(router, more, at?, &[]),
                    _ => self.add_url(router, more, at?, &[]),
                }
                Some(Val::Null)
            }
            _ => None,
        }
    }

    /// Make the routes of what was registered on a router.
    pub fn drf_finish(&self, router: &Rc<Router>) {
        let entries = router
            .prop("registry")
            .map(|r| r.items())
            .unwrap_or_default();
        let base = router
            .prop("%base")
            .and_then(|b| b.as_str())
            .unwrap_or_default();
        let slash = match router
            .option("trailing_slash")
            .or_else(|| router.prop("trailing_slash"))
        {
            Some(Val::Bool(false)) => "",
            Some(Val::Str(text)) if text.is_empty() => "",
            _ => "/",
        };
        // use_regex_path=False writes everything as path() does.
        let angles = router.option("use_regex_path").and_then(|r| r.as_bool()) == Some(false);
        let dialect = if angles {
            Dialect::Angle
        } else {
            Dialect::Regex
        };
        for entry in entries {
            let parts = entry.items();
            let [prefix, view, file, line] = parts.as_slice() else {
                continue;
            };
            let place = (
                file.as_str().unwrap_or_default(),
                line.as_int()
                    .and_then(|l| u32::try_from(l).ok())
                    .unwrap_or(0),
            );
            let Ok(prefix) = self.path_text(prefix) else {
                self.look_at(
                    &place.0,
                    place.1,
                    &written(prefix),
                    "The path is only known at run time.",
                );
                continue;
            };
            let Val::Class(class) = view else {
                self.look_at(
                    &place.0,
                    place.1,
                    &format!("{prefix} {}", written(view)),
                    "This view set could not be followed.",
                );
                continue;
            };
            let lookup = self.lookup_group(class, angles);
            let routes = self.drf_routes(router, class, &prefix, &lookup, slash);
            for (path, actions, extra) in routes {
                let raw = format!("{base}{path}");
                let forms = match paths::forms(dialect, &raw, &[]) {
                    Ok(mut forms) => {
                        for remark in self.own_converters("django", dialect, &raw, &mut forms) {
                            self.notes.borrow_mut().insert(remark);
                        }
                        forms
                    }
                    Err(why) => {
                        self.look_at(&place.0, place.1, &raw, &why);
                        continue;
                    }
                };
                for form in forms {
                    let path = form.path.clone();
                    let mut types = form.types.clone();
                    if !angles {
                        for (name, schema) in &mut types {
                            let rule = form
                                .patterns
                                .iter()
                                .find(|(n, _)| n == name)
                                .map(|(_, p)| p.as_str());
                            *schema = super::drf::as_text(schema, rule);
                        }
                    }
                    for (name, schema) in self.lookup_type(class, &path) {
                        if !types.iter().any(|(n, _)| *n == name) {
                            types.push((name, schema));
                        }
                    }
                    let mut options = self.types_option(&types).entries();
                    options.push(("%drf".to_owned(), Val::Bool(true)));
                    let texts = if angles {
                        Vec::new()
                    } else {
                        super::ops::names_of(&path)
                    };
                    options.push((
                        "%texts".to_owned(),
                        Val::list(texts.iter().map(Val::str).collect()),
                    ));
                    let handler = Val::map(vec![
                        ("%view".to_owned(), Val::Class(Rc::clone(class))),
                        (
                            "%actions".to_owned(),
                            Val::map(
                                actions
                                    .iter()
                                    .map(|(m, a)| (m.clone(), Val::str(a)))
                                    .collect(),
                            ),
                        ),
                        ("%given".to_owned(), extra.clone()),
                    ]);
                    let methods = actions.iter().map(|(m, _)| m.to_uppercase()).collect();
                    self.put_route(
                        router,
                        methods,
                        Ok(path),
                        handler,
                        Some(Val::map(options)),
                        place.clone(),
                        false,
                    );
                }
            }
        }
    }

    /// The part of a path that names one item, as the router writes it.
    fn lookup_group(&self, class: &Rc<Class>, angles: bool) -> String {
        let name = self.lookup_name(class);
        let text = |key: &str| class.find_fixed(key).and_then(|v| v.as_str());
        if angles {
            let kind = text("lookup_value_converter").unwrap_or_else(|| "str".to_owned());
            return format!("<{kind}:{name}>");
        }
        let rule = text("lookup_value_regex").unwrap_or_else(|| "[^/.]+".to_owned());
        format!("(?P<{name}>{rule})")
    }

    fn lookup_name(&self, class: &Rc<Class>) -> String {
        class
            .find_fixed("lookup_url_kwarg")
            .or_else(|| class.find_fixed("lookup_field"))
            .and_then(|l| l.as_str())
            .unwrap_or_else(|| "pk".to_owned())
    }

    /// The type of the lookup, from the model or a pattern.
    fn lookup_type(&self, class: &Rc<Class>, path: &str) -> Vec<(String, Value)> {
        let name = self.lookup_name(class);
        if !path.contains(&format!("{{{name}}}")) {
            return Vec::new();
        }
        let field = class
            .find_fixed("lookup_field")
            .and_then(|l| l.as_str())
            .unwrap_or_else(|| "pk".to_owned());
        let Some(model) = self.view_model(class) else {
            return Vec::new();
        };
        let schema = if matches!(field.as_str(), "pk" | "id") {
            Some(self.key_schema(&model))
        } else {
            self.django_fields(&model)
                .into_iter()
                .find(|f| f.name == field)
                .map(|f| f.schema)
        };
        schema
            .filter(|s| !is_unknown_schema(s))
            .map(|mut s| {
                if let Some(map) = s.as_object_mut() {
                    map.shift_remove("readOnly");
                }
                (name, s)
            })
            .into_iter()
            .collect()
    }

    pub fn view_model(&self, class: &Rc<Class>) -> Option<Rc<Class>> {
        if let Some(Val::Class(model)) =
            class.find_fixed("queryset").and_then(|q| q.entry("%query"))
        {
            return Some(model);
        }
        if let Some(Val::Class(model)) = class.find_fixed("model") {
            return Some(model);
        }
        let Some(Val::Class(serializer)) = class.find_fixed("serializer_class") else {
            return None;
        };
        match serializer.find_fixed("Meta")? {
            Val::Class(meta) => match meta.find_fixed("model")? {
                Val::Class(model) => Some(model),
                _ => None,
            },
            _ => None,
        }
    }

    /// Path pattern, actions by method and settings of every route of a view set.
    fn drf_routes(
        &self,
        router: &Rc<Router>,
        class: &Rc<Class>,
        prefix: &str,
        lookup: &str,
        slash: &str,
    ) -> Vec<RouteOf> {
        let fill = |url: &str, path: &str| {
            let text = url
                .replace("{prefix}", prefix)
                .replace("{lookup}", lookup)
                .replace("{url_path}", path)
                .replace("{trailing_slash}", slash);
            let text = text
                .trim_start_matches('^')
                .trim_end_matches('$')
                .to_owned();
            // An empty prefix leaves no slash in front.
            if prefix.is_empty() {
                text.trim_start_matches('/').to_owned()
            } else {
                text
            }
        };
        let mut out = Vec::new();
        // http_method_names of the view set leaves out the others.
        let allowed = class
            .find_fixed("http_method_names")
            .map(|n| method_list(&n));
        let answers = |method: &str| {
            let is = |list: &Vec<String>| list.iter().any(|m| m.eq_ignore_ascii_case(method));
            allowed.as_ref().is_none_or(is)
        };
        let mut extra = self.extra_actions(class);
        for one in &mut extra {
            one.2.retain(|(m, _)| answers(m));
        }
        extra.retain(|one| !one.2.is_empty());
        let take = |url: &str, mapping: &[(String, String)], out: &mut Vec<RouteOf>| {
            let actions: Vec<(String, String)> = mapping
                .iter()
                .filter(|(m, a)| answers(m) && self.has_action(class, a))
                .cloned()
                .collect();
            if !actions.is_empty() {
                out.push((fill(url, ""), actions, Val::Nothing));
            }
        };
        let custom = router
            .prop("%routes")
            .map(|r| r.items())
            .unwrap_or_default();
        if custom.is_empty() {
            let own = |list: &[(&str, &str)]| -> Vec<(String, String)> {
                list.iter()
                    .map(|(m, a)| ((*m).to_owned(), (*a).to_owned()))
                    .collect()
            };
            take("{prefix}{trailing_slash}", &own(LIST_ACTIONS), &mut out);
            for (detail, path, actions, given) in &extra {
                let url = if *detail {
                    "{prefix}/{lookup}/{url_path}{trailing_slash}"
                } else {
                    "{prefix}/{url_path}{trailing_slash}"
                };
                out.push((fill(url, path), actions.clone(), given.clone()));
            }
            take(
                "{prefix}/{lookup}{trailing_slash}",
                &own(DETAIL_ACTIONS),
                &mut out,
            );
            return out;
        }
        for route in custom {
            let Some((_, args, named)) = route.as_call() else {
                continue;
            };
            let given = Given {
                args: args.to_vec(),
                named: named.to_vec(),
            };
            let Some(url) = given.text(0, "url") else {
                continue;
            };
            if called(&route).is_some_and(|(_, n)| n == "DynamicRoute") {
                let detail = given
                    .name("detail")
                    .or_else(|| given.args.get(2).cloned())
                    .and_then(|d| d.as_bool());
                for (is_detail, path, actions, more) in &extra {
                    if detail.is_none_or(|d| d == *is_detail) {
                        out.push((fill(&url, path), actions.clone(), more.clone()));
                    }
                }
                continue;
            }
            let mapping: Vec<(String, String)> = given
                .get(1, "mapping")
                .map(|m| m.entries())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(m, a)| Some((m, a.as_str()?)))
                .collect();
            take(&url, &mapping, &mut out);
        }
        out
    }

    /// Methods marked with @action: detail, path, actions by method, settings.
    fn extra_actions(&self, class: &Rc<Class>) -> Vec<ExtraOf> {
        let mut out: Vec<ExtraOf> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut mapped: Vec<(String, String, String)> = Vec::new();
        for near in class.line_up() {
            for (name, func) in near.methods.borrow().iter() {
                for (dec, _) in &func.decorators {
                    // @other.mapping.delete
                    if let Some((of, method)) = dec.as_member() {
                        if let Some((Val::Func(first), "mapping")) = of.as_member() {
                            mapped.push((first.name.clone(), method.to_owned(), name.clone()));
                            continue;
                        }
                    }
                    let Some((_, word)) = called(dec) else {
                        continue;
                    };
                    if !matches!(word.as_str(), "action" | "list_route" | "detail_route")
                        || seen.contains(name)
                    {
                        continue;
                    }
                    seen.push(name.clone());
                    let Some((_, args, named)) = dec.as_call() else {
                        continue;
                    };
                    let given = Given {
                        args: args.to_vec(),
                        named: named.to_vec(),
                    };
                    let detail = word == "detail_route"
                        || given.get(1, "detail").and_then(|d| d.as_bool()) == Some(true);
                    let methods = given
                        .get(0, "methods")
                        .filter(|m| !m.is_nothing())
                        .map(|m| method_list(&m))
                        .unwrap_or_else(|| vec!["GET".to_owned()]);
                    let path = given
                        .name("url_path")
                        .and_then(|p| p.as_str())
                        .unwrap_or_else(|| name.clone());
                    let actions = methods
                        .iter()
                        .map(|m| (m.to_lowercase(), name.clone()))
                        .collect();
                    out.push((detail, path, actions, given.table()));
                }
            }
        }
        for (first, method, name) in mapped {
            if let Some(entry) = out
                .iter_mut()
                .find(|e| e.2.iter().any(|(_, a)| *a == first))
            {
                entry.2.push((method.to_lowercase(), name));
            }
        }
        out
    }

    // ----- What views do by themselves -----

    /// A setting of a view, from the route, the class or the project.
    pub fn view_setting(&self, owner: &Val, class: &Rc<Class>, name: &str) -> Option<Val> {
        owner
            .entry(name)
            .or_else(|| class.find_fixed(name))
            .or_else(|| self.rest_setting(name))
    }

    /// What the project sets for every view.
    pub fn rest_setting(&self, name: &str) -> Option<Val> {
        let table = self.django_setting("REST_FRAMEWORK")?;
        let key = match name {
            "authentication_classes" => "DEFAULT_AUTHENTICATION_CLASSES",
            "permission_classes" => "DEFAULT_PERMISSION_CLASSES",
            "pagination_class" => "DEFAULT_PAGINATION_CLASS",
            "filter_backends" => "DEFAULT_FILTER_BACKENDS",
            "parser_classes" => "DEFAULT_PARSER_CLASSES",
            _ => return None,
        };
        let val = table.entry(key)?;
        // Classes are named by strings there.
        let named = |v: &Val| match v {
            Val::Str(text) => self
                .dotted(text)
                .unwrap_or_else(|| super::interp::library(text)),
            other => other.clone(),
        };
        Some(match &val {
            Val::List(_) => Val::list(val.items().iter().map(named).collect()),
            other => named(other),
        })
    }

    fn serializer_class(&self, owner: &Val, class: &Rc<Class>) -> Val {
        if class.find_method("get_serializer_class").is_some() {
            return self.call_method(owner, "get_serializer_class", Given::default(), None);
        }
        owner
            .entry("serializer_class")
            .or_else(|| class.find_fixed("serializer_class"))
            .unwrap_or(Val::Nothing)
    }

    fn serializer(&self, owner: &Val, class: &Rc<Class>, given: Given) -> Val {
        match self.serializer_class(owner, class) {
            Val::Class(serializer) => self.instance(&serializer, given, None),
            Val::OneOf(all) => Val::one_of(
                all.iter()
                    .filter_map(|c| match c {
                        Val::Class(c) => Some(self.instance(c, given.clone(), None)),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => Val::opaque(None),
        }
    }

    pub fn django_view_call(
        &self,
        owner: &Val,
        class: &Rc<Class>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        match name {
            "get_serializer" => self.serializer(owner, class, given),
            "get_serializer_class" => owner
                .entry("serializer_class")
                .or_else(|| class.find_fixed("serializer_class"))
                .unwrap_or(Val::Nothing),
            "get_queryset" => class
                .find_fixed("queryset")
                .or_else(|| match class.find_fixed("model") {
                    Some(Val::Class(model)) => Some(super::models::query(&model)),
                    _ => None,
                })
                .unwrap_or_else(|| Val::opaque(at)),
            "get_object" => {
                self.not_found();
                let rows = self.call_method(owner, "get_queryset", Given::default(), at);
                match rows.entry("%query") {
                    Some(Val::Class(model)) => self.row(&model),
                    _ => Val::opaque(at),
                }
            }
            "filter_queryset" | "paginate_queryset" => {
                given.args.first().cloned().unwrap_or(Val::Nothing)
            }
            "get_paginated_response" => {
                self.paged(&given.args.first().cloned().unwrap_or(Val::Nothing))
            }
            "get_permissions" => {
                let list = self.view_setting(owner, class, "permission_classes");
                list.unwrap_or_else(|| Val::list(Vec::new()))
            }
            "get_authenticators" => {
                let list = self.view_setting(owner, class, "authentication_classes");
                list.unwrap_or_else(|| Val::list(Vec::new()))
            }
            "perform_create"
            | "perform_update"
            | "perform_destroy"
            | "initial"
            | "check_object_permissions"
            | "check_permissions"
            | "finalize_response"
            | "get_success_headers"
            | "get_context_data"
            | "get_serializer_context"
            | "initialize_request" => Val::opaque(at),
            "permission_denied" => {
                let (mime, body) = super::replies::error_body("drf", None);
                self.note(|r| r.reply(Some(403), mime, body));
                self.halted.set(true);
                Val::Nothing
            }
            "render_to_response" | "form_invalid" => {
                reply(None, "text/html", Some(Val::shaped(string_schema())))
            }
            "form_valid" => reply(Some(302), "", None),
            "get_form" => self.view_form(owner, class),
            "list" | "create" | "retrieve" | "update" | "partial_update" | "destroy" => {
                self.default_action(owner, class, name)
            }
            "get" | "post" | "put" | "patch" | "delete" => {
                let action = self
                    .library_verbs(class)
                    .into_iter()
                    .find(|(m, _)| m.eq_ignore_ascii_case(name))
                    .map(|(_, a)| a);
                match action {
                    Some(action) => self.default_action(owner, class, &action),
                    None => Val::opaque(at),
                }
            }
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    /// What the mixins of REST framework and the pages of Django answer.
    pub fn default_action(&self, owner: &Val, class: &Rc<Class>, action: &str) -> Val {
        let json = |status: i64, body: Val| reply(Some(status), "application/json", Some(body));
        let shape = |many: bool| {
            let named = if many {
                vec![("many".to_owned(), Val::Bool(true))]
            } else {
                Vec::new()
            };
            let made = self.serializer(
                owner,
                class,
                Given {
                    args: Vec::new(),
                    named,
                },
            );
            Val::shaped(self.schema_of(&made))
        };
        let take = |partial: bool| {
            let data = Val::http(crate::langs::script::value::Http::Body);
            let given = if partial {
                vec![("partial".to_owned(), Val::Bool(true))]
            } else {
                Vec::new()
            };
            let made = self.serializer(
                owner,
                class,
                Given {
                    args: Vec::new(),
                    named: given,
                },
            );
            self.takes_serializer(&made, &data);
            self.note(|r| {
                r.reply(
                    Some(400),
                    Some("application/json".to_owned()),
                    Some(super::drf::invalid(false)),
                )
            });
        };
        match action {
            "list" => {
                // Code of its own chooses the rows and may read the query.
                self.call_method(owner, "get_queryset", Given::default(), None);
                self.list_params(owner, class);
                let rows = shape(true);
                let pages = self.view_setting(owner, class, "pagination_class");
                match pages.filter(|p| !p.is_nothing()) {
                    Some(kind) => self.paged_by(&kind, &rows),
                    None => json(200, rows),
                }
            }
            "create" => {
                take(false);
                self.saved(owner, class, "perform_create");
                json(201, shape(false))
            }
            "retrieve" => {
                self.call_method(owner, "get_object", Given::default(), None);
                json(200, shape(false))
            }
            "update" | "partial_update" => {
                self.call_method(owner, "get_object", Given::default(), None);
                take(action == "partial_update");
                self.saved(owner, class, "perform_update");
                json(200, shape(false))
            }
            "destroy" => {
                self.call_method(owner, "get_object", Given::default(), None);
                reply(Some(204), "", None)
            }
            "page" => {
                if class
                    .outside_bases()
                    .iter()
                    .any(|(_, n)| matches!(last(n), "DetailView" | "UpdateView" | "DeleteView"))
                {
                    self.not_found();
                }
                reply(Some(200), "text/html", Some(Val::shaped(string_schema())))
            }
            "form"
                if class
                    .outside_bases()
                    .iter()
                    .any(|(_, n)| last(n) == "DeleteView") =>
            {
                self.not_found();
                self.call_method(
                    owner,
                    "form_valid",
                    Given::of(vec![Val::opaque(None)]),
                    None,
                )
            }
            "form" => {
                if class
                    .outside_bases()
                    .iter()
                    .any(|(_, n)| last(n) == "UpdateView")
                {
                    self.not_found();
                }
                self.form_posted(owner, class)
            }
            "redirect" => {
                let lasting = class.find_fixed("permanent").and_then(|p| p.as_bool()) == Some(true);
                reply(Some(if lasting { 301 } else { 302 }), "", None)
            }
            _ => Val::Nothing,
        }
    }

    fn saved(&self, owner: &Val, class: &Rc<Class>, hook: &str) {
        if class.find_method(hook).is_some() {
            let made = self.serializer(owner, class, Given::default());
            self.call_method(owner, hook, Given::of(vec![made]), None);
        }
    }

    /// Query parameters of filters and pages.
    pub fn list_params(&self, owner: &Val, class: &Rc<Class>) {
        let read = |name: &str, schema: Value| {
            self.note(|r| r.read(Slot::Query, name, schema, false));
        };
        for backend in self
            .view_setting(owner, class, "filter_backends")
            .map(|b| b.items())
            .unwrap_or_default()
        {
            let word = backend
                .ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_default();
            match word.as_str() {
                "SearchFilter" => {
                    if class.find_fixed("search_fields").is_some() {
                        read("search", string_schema());
                    }
                }
                "OrderingFilter" => read("ordering", string_schema()),
                "DjangoFilterBackend" => {
                    let model = self.view_model(class);
                    let fields = class
                        .find_fixed("filterset_fields")
                        .or_else(|| class.find_fixed("filter_fields"));
                    let mut names: Vec<(String, String)> = Vec::new();
                    match &fields {
                        Some(map @ Val::Map(_)) => {
                            for (name, lookups) in map.entries() {
                                for lookup in lookups.items().iter().filter_map(Val::as_str) {
                                    let full = if lookup == "exact" {
                                        name.clone()
                                    } else {
                                        format!("{name}__{lookup}")
                                    };
                                    names.push((full, name.clone()));
                                }
                            }
                        }
                        Some(list) => {
                            names.extend(
                                list.items()
                                    .iter()
                                    .filter_map(Val::as_str)
                                    .map(|n| (n.clone(), n)),
                            );
                        }
                        None => {}
                    }
                    for (full, name) in names {
                        let schema = model
                            .as_ref()
                            .and_then(|m| {
                                self.django_fields(m).into_iter().find(|f| f.name == name)
                            })
                            .map_or_else(string_schema, |f| f.schema);
                        read(&full, schema);
                    }
                    let set = class
                        .find_fixed("filterset_class")
                        .or_else(|| class.find_fixed("filter_class"));
                    if let Some(Val::Class(set)) = set {
                        self.filter_set(&set);
                    }
                }
                _ => {}
            }
        }
    }

    /// The parameters of a FilterSet class.
    fn filter_set(&self, set: &Rc<Class>) {
        let mut model = None;
        if let Some(Val::Class(meta)) = set.find_fixed("Meta") {
            if let Some(Val::Class(found)) = meta.find_fixed("model") {
                model = Some(found);
            }
            for (name, lookups) in match meta.find_fixed("fields") {
                Some(map @ Val::Map(_)) => map.entries(),
                Some(list) => list
                    .items()
                    .iter()
                    .filter_map(|n| Some((n.as_str()?, Val::str("exact"))))
                    .collect(),
                None => Vec::new(),
            } {
                let schema = model
                    .as_ref()
                    .and_then(|m| self.django_fields(m).into_iter().find(|f| f.name == name))
                    .map_or_else(string_schema, |f| f.schema);
                for lookup in lookups.items().iter().filter_map(Val::as_str) {
                    let full = if lookup == "exact" {
                        name.clone()
                    } else {
                        format!("{name}__{lookup}")
                    };
                    self.note(|r| r.read(Slot::Query, &full, schema.clone(), false));
                }
            }
        }
        for near in set.line_up() {
            for (name, val) in near.statics.borrow().iter() {
                let Some((_, word)) = called(val) else {
                    continue;
                };
                let schema = match word.as_str() {
                    "NumberFilter" => json!({"type": "number"}),
                    "BooleanFilter" => json!({"type": "boolean"}),
                    "DateFilter" => json!({"type": "string", "format": "date"}),
                    "DateTimeFilter" | "IsoDateTimeFilter" => {
                        json!({"type": "string", "format": "date-time"})
                    }
                    "UUIDFilter" => json!({"type": "string", "format": "uuid"}),
                    w if w.ends_with("Filter") => string_schema(),
                    _ => continue,
                };
                self.note(|r| r.read(Slot::Query, name, schema, false));
            }
        }
    }

    /// One page of rows as the pagination class of the project gives it.
    pub fn paged(&self, rows: &Val) -> Val {
        let kind = self
            .shared
            .borrow()
            .get("local:%owner")
            .cloned()
            .and_then(|owner| {
                let class = self.class_of(&owner)?;
                self.view_setting(&owner, &class, "pagination_class")
            })
            .unwrap_or_else(|| Val::ext("rest_framework", &["pagination", "PageNumberPagination"]));
        self.paged_by(&kind, rows)
    }

    fn paged_by(&self, kind: &Val, rows: &Val) -> Val {
        let read = |name: String, schema: Value| {
            self.note(|r| r.read(Slot::Query, &name, schema, false));
        };
        let class = match kind {
            Val::Class(class) => Some(Rc::clone(class)),
            Val::Inst(inst) => Some(Rc::clone(&inst.class)),
            _ => None,
        };
        let word = match &class {
            Some(class) => class
                .outside_bases()
                .first()
                .map(|(_, n)| last(n).to_owned())
                .unwrap_or_default(),
            None => kind
                .ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_default(),
        };
        let setting = |name: &str, default: &str| {
            class
                .as_ref()
                .and_then(|c| c.find_fixed(name))
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| default.to_owned())
        };
        match word.as_str() {
            "LimitOffsetPagination" => {
                read(
                    setting("limit_query_param", "limit"),
                    json!({"type": "integer"}),
                );
                read(
                    setting("offset_query_param", "offset"),
                    json!({"type": "integer"}),
                );
            }
            "CursorPagination" => read(setting("cursor_query_param", "cursor"), string_schema()),
            _ => read(
                setting("page_query_param", "page"),
                json!({"type": "integer"}),
            ),
        }
        let size = setting("page_size_query_param", "");
        if !size.is_empty() {
            read(size, json!({"type": "integer"}));
        }
        // A class of its own may put the page together differently.
        if let Some(func) = class
            .as_ref()
            .and_then(|c| c.find_method("get_paginated_response"))
        {
            let owner = class.as_ref().map_or(Val::Nothing, |c| self.stand_in(c));
            return self.call_func(&func, Given::of(vec![rows.clone()]), Some(owner), None);
        }
        let link = json!({"type": "string", "format": "uri", "nullable": true});
        let mut fields = vec![
            ("next".to_owned(), link.clone()),
            ("previous".to_owned(), link),
            ("results".to_owned(), self.schema_of(rows)),
        ];
        if word != "CursorPagination" {
            fields.insert(0, ("count".to_owned(), json!({"type": "integer"})));
        }
        let needed = fields
            .iter()
            .filter(|(n, _)| n == "count" || n == "results")
            .map(|(n, _)| n.clone())
            .collect();
        reply(
            Some(200),
            "application/json",
            Some(Val::shaped(object_schema(fields, needed))),
        )
    }

    /// The function behind a view for a method, with the object it runs on.
    pub fn view_part(&self, view: &Val, method: &str) -> Option<ViewPart> {
        let Some(Val::Class(class)) = view.entry("%view") else {
            return None;
        };
        let owner = self.view_object(&class, view.entry("%given"));
        let action = match view.entry("%actions") {
            Some(actions) => actions.entry(&method.to_lowercase())?.as_str()?,
            None => method.to_lowercase(),
        };
        let func = class.find_method(&action).or_else(|| {
            // HEAD runs what GET runs.
            (action == "head")
                .then(|| class.find_method("get"))
                .flatten()
        });
        Some((owner, class, action, func))
    }

    /// A fresh object of a view class with the settings of its route.
    pub fn view_object(&self, class: &Rc<Class>, given: Option<Val>) -> Val {
        let owner = self.stand_in(class);
        let Val::Inst(inst) = &owner else {
            return owner;
        };
        let mut props = inst.props.borrow().clone();
        for (key, val) in given.map(|g| g.entries()).unwrap_or_default() {
            if !matches!(key.as_str(), "methods" | "detail" | "url_path" | "url_name") {
                crate::langs::script::value::put(&mut props, &key, val);
            }
        }
        Val::Inst(Rc::new(crate::langs::script::value::Inst {
            class: Rc::clone(class),
            props: std::cell::RefCell::new(props),
        }))
    }
}

/// django.views.static.serve and the handler of static folders.
fn is_file_view(view: &Val) -> bool {
    super::routers::is_static(view)
        || view
            .ext_name()
            .is_some_and(|(p, n)| p == "django" && n.ends_with("static.serve"))
}

/// path(_("boats/"), ...): the text of the source stands for its translations.
fn untranslated(route: Val) -> Val {
    let text = route.as_call().and_then(|(of, args, _)| {
        let (_, name) = of.ext_name()?;
        name.contains("gettext").then(|| args.last().cloned())?
    });
    text.unwrap_or(route)
}

/// The list in `(patterns, "app")` or `(patterns, "app", "name")`; `None` for a plain
/// list of URLs.
fn named_list(items: &[Val]) -> Option<Val> {
    let named = items
        .get(1..)
        .unwrap_or_default()
        .iter()
        .all(|i| matches!(i, Val::Str(_) | Val::Null) || i.is_opaque());
    items.first().filter(|_| named).cloned()
}
