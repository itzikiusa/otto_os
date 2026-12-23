//! ASP.NET Core's endpoints: minimal APIs, route groups, middleware, conventional
//! controller routes and the login setup. Carter modules add their routes the
//! same way.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::json;

use super::http::*;
use crate::langs::oo::answers::{answers, is_response, refine, typed};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Code, Frame, Sym, Target, Val, Vm};
use crate::langs::oo::handler::{
    empty, mime_named, untold, with_body, Reading, BINARY, HTML, JSON, TEXT,
};
use crate::langs::oo::ir::*;
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{text, Dialect, Guard, Kept, Login, Origin, Rule, Web};
use crate::langs::oo::schema::{problem, unwrap};
use crate::langs::oo::status::status_of;
use crate::model::{Place, Reply, Request, Scheme};

pub(crate) const NAME: &str = "aspnetcore";
pub(crate) const APP: &str = "aspnet.app";
const SERVICES: &str = "aspnet.services";
/// Routes just added; `Kept.node` and `Kept.line` say which.
const ADDED: &str = "aspnet.added";
/// Conventional routes and conventions kept for the controllers: `Kept.text` is
/// the kind.
const FACT: &str = "aspnet.fact";

pub(crate) struct Minimal {
    pub services: Rc<HashSet<String>>,
}

/// A fact noted while the setup ran, for the readers that come after it.
pub(crate) fn facts<'a>(w: &'a Web<'_>, kind: &str) -> Vec<&'a Kept> {
    let is_fact = |k: &Kept| matches!(k.vals.first(), Some(Val::Host(FACT, _)));
    w.kept
        .iter()
        .filter(|k| k.text.as_deref() == Some(kind) && is_fact(k))
        .collect()
}

/// Put the routes of a reader where the application maps them, with the login
/// that is asked for there.
pub(crate) fn attach(w: &mut Web<'_>, node: usize, kind: &str) {
    let mut at: Vec<usize> = facts(w, &format!("{kind}-at"))
        .iter()
        .map(|k| k.node)
        .collect();
    at.dedup();
    let logins: Vec<Login> = facts(w, &format!("{kind}-login"))
        .iter()
        .filter_map(|k| k.login.clone())
        .collect();
    for login in logins {
        w.guard(node, Guard::login(login));
    }
    if let [only] = at.as_slice() {
        w.mount(node, *only, Some(String::new()), Vec::new());
    }
}

/// Note where controllers or pages are mapped; what follows in the chain is
/// about all of them.
fn mapped(w: &mut Web<'_>, id: usize, kind: &str) -> Val {
    let at = Kept {
        node: id,
        ..Kept::default()
    };
    note_fact(w, &format!("{kind}-at"), at);
    chain(w, id, Some(kind))
}

/// The value of a call that maps something without a route of its own.
fn chain(w: &mut Web<'_>, id: usize, kind: Option<&str>) -> Val {
    let k = w.keep(Kept {
        node: id,
        methods: kind.map(str::to_owned).into_iter().collect(),
        ..Kept::default()
    });
    Val::Host(ADDED, k)
}

fn note_fact(w: &mut Web<'_>, kind: &str, kept: Kept) {
    w.keep(Kept {
        text: Some(kind.to_owned()),
        vals: vec![Val::Host(FACT, 0)],
        ..kept
    });
}

const BUILDERS: &[&str] = &[
    "IEndpointRouteBuilder",
    "WebApplication",
    "IApplicationBuilder",
    "RouteGroupBuilder",
];

impl Dialect for Minimal {
    fn packages(&self) -> &[&str] {
        &[""]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "MapGet",
            "MapPost",
            "MapPut",
            "MapDelete",
            "MapPatch",
            "MapMethods",
            "Map",
            "MapGroup",
            "MapFallback",
            "MapControllers",
            "MapControllerRoute",
            "MapDefaultControllerRoute",
            "MapAreaControllerRoute",
            "MapRoute",
            "MapHttpRoute",
            "UseMvc",
            "UseMvcWithDefaultRoute",
            "UseEndpoints",
            "UseMiddleware",
            "AddAuthentication",
            "AddAuthorization",
            "AddJwtBearer",
            "AddCookie",
            "AddScheme",
            "AddRazorPages",
            "AddMvc",
            "AddControllers",
            "MapHealthChecks",
            "MapIdentityApi",
            "MapFallbackToFile",
            "MapCarter",
            "UseFastEndpoints",
            "MapPageRoute",
            "MapOpenApi",
            "MapMetrics",
            "AddFastEndpoints",
            "MapFormPost",
            "AddAuthorizationBuilder",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let name = ty.simple();
        if BUILDERS.contains(&name) {
            let origin = if injected {
                Origin::Injected
            } else {
                Origin::Orphan
            };
            return Some(Val::Host(APP, w.node(NAME, origin)));
        }
        matches!(
            name,
            "IServiceCollection" | "AuthenticationBuilder" | "IMvcBuilder"
        )
        .then_some(Val::Host(SERVICES, 0))
    }

    fn starts(&self, w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> bool {
        if class.name.starts_with("Startup") && class.method("Configure").is_some() {
            startup(w, vm, class);
            return true;
        }
        if vm
            .prog
            .ancestor(class, &["ICarterModule", "CarterModule"])
            .is_some()
        {
            carter(w, vm, class);
            return true;
        }
        false
    }

    fn based(&self, w: &mut Web<'_>, _vm: &Vm<'_>, frame: &Frame, parent: &Type, args: &Args) {
        if parent.simple() != "CarterModule" {
            return;
        }
        match (w.scope.last().copied(), args.first()) {
            (Some(node), Some((_, Val::Str(path)))) => w.nodes[node].prefix.clone_from(path),
            (_, None | Some((_, Val::Null))) | (None, _) => {}
            (Some(node), _) => {
                let line = frame.scope.class.as_ref().map_or(0, |c| c.line);
                w.unknown_front(node, &frame.file(), line, "base(...)");
            }
        }
    }

    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Sym(s), "Services") if is_builder(s) => Some(Val::Host(SERVICES, 0)),
            (Val::Host(SERVICES, _), "Services") => Some(recv.clone()),
            _ => None,
        }
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        to: &Target,
        val: &Val,
        _line: u32,
    ) -> bool {
        // Every endpoint without a rule of its own asks for a login.
        let Target::Member(_, name) = to else {
            return false;
        };
        match (name.as_str(), val) {
            ("FallbackPolicy", Val::Null) => false,
            ("FallbackPolicy", _) => {
                everywhere(w);
                true
            }
            ("AssumeDefaultVersionWhenUnspecified", Val::Bool(true)) => {
                note_fact(w, "versions-optional", Kept::default());
                true
            }
            ("ApiVersionReader", _) => {
                let mut places = Vec::new();
                version_places(val, &mut places);
                let fact = Kept {
                    paths: places,
                    ..Kept::default()
                };
                note_fact(w, "versions-reader", fact);
                true
            }
            ("RootDirectory", Val::Str(dir)) => {
                let fact = Kept {
                    paths: vec![dir.clone()],
                    ..Kept::default()
                };
                note_fact(w, "pages-root", fact);
                true
            }
            _ => false,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(Val::Host(APP, id)) => self.app(w, vm, frame, c, *id),
            Some(Val::Host(ADDED, k)) => {
                added(w, vm, c, *k);
                Some(Val::Host(ADDED, *k))
            }
            Some(Val::Host(SERVICES, _)) => services_call(w, vm, frame, c),
            Some(Val::Obj(o)) if w.scope.last().is_some() => {
                // `this.RequireAuthorization()` in a module's constructor.
                vm.prog.ancestor(&o.class, &["CarterModule"])?;
                let node = *w.scope.last()?;
                protect(c).map(|login| {
                    w.guard(node, Guard::login(login));
                    Val::Unknown
                })
            }
            Some(Val::Sym(s)) if c.name == "Build" && is_builder(s) => {
                Some(Val::Host(APP, w.node(NAME, Origin::Made)))
            }
            Some(recv) if c.name == "Create" && type_name(recv) == Some("WebApplication") => {
                Some(Val::Host(APP, w.node(NAME, Origin::Made)))
            }
            Some(recv) => {
                // Web API 2 and MVC 5 keep their routes in a table.
                if matches!(c.name, "MapHttpRoute" | "MapRoute" | "MapAreaRoute") {
                    conventional(w, frame, c);
                    return Some(Val::Unknown);
                }
                // `webBuilder.Configure(app => ...)`
                if c.name == "Configure" && is_web_host(recv) {
                    let f = c.last().filter(|v| v.is_fn())?.clone();
                    if let Val::Fn(closure) = &f {
                        if closure.params().len() == 1 {
                            let app = Val::Host(APP, w.node(NAME, Origin::Made));
                            vm.invoke(w, &f, vec![(None, app)]);
                            return Some(recv.clone());
                        }
                    }
                }
                if matches!(c.name, "ConfigureWebHostDefaults" | "ConfigureWebHost") {
                    let f = c.last().filter(|v| v.is_fn())?.clone();
                    let host = Val::Typed(Type::plain("IWebHostBuilder"));
                    vm.invoke(w, &f, vec![(None, host)]);
                    return Some(recv.clone());
                }
                if convention(w, c) {
                    return Some(recv.clone());
                }
                if c.name == "ConfigureServices" {
                    let f = c.last().filter(|v| v.is_fn())?.clone();
                    let count = if let Val::Fn(f) = &f {
                        f.params().len()
                    } else {
                        0
                    };
                    let mut args: Args = vec![(None, Val::Unknown); count.saturating_sub(1)];
                    args.push((None, Val::Host(SERVICES, 0)));
                    vm.invoke(w, &f, args);
                    return Some(recv.clone());
                }
                None
            }
            None => {
                // `RequireAuthorization()` in a module's constructor.
                let node = *w.scope.last()?;
                let login = protect(c).filter(|_| w.nodes[node].framework == "carter")?;
                w.guard(node, Guard::login(login));
                Some(Val::Unknown)
            }
        }
    }
}

fn type_name(val: &Val) -> Option<&str> {
    match val {
        Val::Sym(s) if !s.is_call => Some(&s.name),
        Val::Type(t) => Some(t.simple()),
        _ => None,
    }
}

/// `WebApplication.CreateBuilder(args)` and its shorter forms.
fn is_builder(s: &Sym) -> bool {
    if spent() {
        return false;
    }
    let made = matches!(
        s.name.as_str(),
        "CreateBuilder" | "CreateSlimBuilder" | "CreateEmptyBuilder"
    );
    let from = s.recv.as_ref();
    s.is_call
        && if made {
            from.and_then(type_name) == Some("WebApplication")
        } else {
            // A library's extension hands the builder on.
            matches!(from, Some(Val::Sym(up)) if is_builder(up))
        }
}

/// What the options of controllers and pages say of all of them.
fn convention(w: &mut Web<'_>, c: &CallIn<'_>) -> bool {
    let named = |name: &str| {
        c.args
            .iter()
            .any(|(_, v)| matches!(v, Val::Sym(s) if s.name == name))
    };
    let login = |login: Login, end: &str| Kept {
        paths: c.str(0).map(|p| format!("{p}{end}")).into_iter().collect(),
        login: Some(login),
        ..Kept::default()
    };
    let need = Login::Need(Vec::new());
    match c.name {
        "Add" if named("AuthorizeFilter") => everywhere(w),
        "Add" if named("RouteTokenTransformerConvention") => {
            note_fact(w, "kebab", Kept::default());
        }
        "AuthorizePage" => note_fact(w, "page-login", login(need, "")),
        "AuthorizeFolder" => note_fact(w, "page-login", login(need, "/**")),
        "AllowAnonymousToPage" => note_fact(w, "page-login", login(Login::Open, "")),
        "AllowAnonymousToFolder" => note_fact(w, "page-login", login(Login::Open, "/**")),
        "AddPageRoute" => {
            let paths = [c.str(0), c.str(1)]
                .iter()
                .flatten()
                .map(|s| (*s).to_owned())
                .collect();
            note_fact(
                w,
                "page-route",
                Kept {
                    paths,
                    ..Kept::default()
                },
            );
        }
        _ => return false,
    }
    true
}

fn is_web_host(val: &Val) -> bool {
    match val {
        Val::Typed(t) => t.simple() == "IWebHostBuilder",
        Val::Sym(s) => {
            s.name == "WebHostBuilder"
                || s.name == "CreateDefaultBuilder"
                || s.recv.as_ref().is_some_and(is_web_host)
        }
        _ => false,
    }
}

/// Where the versions of an API are read from: `query:api-version` or
/// `header:X-Version`. One in the path or the media type needs no parameter.
fn version_places(val: &Val, out: &mut Vec<String>) {
    if spent() {
        return;
    }
    for v in val.items() {
        let Val::Sym(s) = &v else { continue };
        let place = match s.name.as_str() {
            "QueryStringApiVersionReader" => "query",
            "HeaderApiVersionReader" => "header",
            "Combine" => {
                for (_, inner) in &s.args {
                    version_places(inner, out);
                }
                continue;
            }
            _ => continue,
        };
        let names: Vec<String> = s.args.iter().filter_map(|(_, v)| v.word()).collect();
        if names.is_empty() && place == "query" {
            out.push("query:api-version".to_owned());
        }
        out.extend(names.iter().map(|n| format!("{place}:{n}")));
    }
}

fn everywhere(w: &mut Web<'_>) {
    w.rules.push(Rule {
        list: usize::MAX,
        methods: Vec::new(),
        paths: Vec::new(),
        within: Vec::new(),
        login: Login::Need(Vec::new()),
    });
}

/// `Startup.Configure`, which the host calls with the application.
fn startup(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) {
    let this = Val::Obj(vm.injected(class, Type::plain(&class.fq)));
    for name in ["ConfigureServices", "Configure"] {
        let Some(func) = class.method(name) else {
            continue;
        };
        let Some(scope) = vm.prog.func_scope(func) else {
            continue;
        };
        let mut args: Args = Vec::new();
        for p in &func.params {
            let ty =
                p.ty.as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &[]))
                    .unwrap_or_default();
            let val = if BUILDERS.contains(&ty.simple()) {
                Val::Host(APP, w.node(NAME, Origin::Made))
            } else {
                vm.instance(w, &ty)
            };
            args.push((None, val));
        }
        vm.call_func(w, func, Some(this.clone()), args);
    }
}

/// Put the Carter modules below the router that maps them.
pub(crate) fn place_modules(w: &mut Web<'_>) {
    let modules: Vec<usize> = facts(w, "carter-module").iter().map(|k| k.node).collect();
    for node in modules {
        attach(w, node, "carter");
    }
}

fn carter(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) {
    let node = w.node("carter", Origin::Made);
    note_fact(
        w,
        "carter-module",
        Kept {
            node,
            ..Kept::default()
        },
    );
    w.scope.push(node);
    let this = vm.make(w, class);
    if let Some((func, _)) = vm.prog.find_method(&Type::plain(&class.fq), "AddRoutes", 1) {
        vm.call_func(w, &func, Some(this), vec![(None, Val::Host(APP, node))]);
    }
    w.scope.pop();
}

impl Minimal {
    fn app(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        frame: &Frame,
        c: &CallIn<'_>,
        id: usize,
    ) -> Option<Val> {
        // `group.MapGet(List, "{id}")`: a method of the program with the same name.
        let ours = c.name.starts_with("Map")
            && matches!(c.arg(0), Some(Val::Fn(_) | Val::Obj(_) | Val::Type(_)))
            && !vm.prog.functions(c.name, &frame.scope).is_empty();
        if ours {
            return None;
        }
        let method = match c.name {
            "MapGet" => Some("GET"),
            "MapPost" | "MapFormPost" => Some("POST"),
            "MapPut" => Some("PUT"),
            "MapDelete" => Some("DELETE"),
            "MapPatch" => Some("PATCH"),
            _ => None,
        };
        if let Some(method) = method {
            // Falco and Giraffe reach this with an array of routes; those have no path.
            let path = path_arg(w, frame, c, c.arg(0))?;
            let handler = handler_arg(c)?;
            return Some(self.endpoint(
                w,
                vm,
                (frame, c, id),
                &[method.to_owned()],
                &path,
                &handler,
            ));
        }
        match c.name {
            "MapMethods" => {
                let path = path_arg(w, frame, c, c.arg(0))?;
                let methods: Vec<String> =
                    c.arg(1)?.items().iter().filter_map(any_method).collect();
                let handler = handler_arg(c)?;
                Some(self.endpoint(w, vm, (frame, c, id), &methods, &path, &handler))
            }
            "Map" => {
                let handler = handler_arg(c)?;
                let path = path_arg(w, frame, c, c.arg(0))?;
                if is_branch(&handler) {
                    let child = w.below(id, Some(template(&path)));
                    vm.invoke(w, &handler, vec![(None, Val::Host(APP, child))]);
                    return Some(Val::Host(APP, id));
                }
                Some(self.endpoint(w, vm, (frame, c, id), &["ANY".to_owned()], &path, &handler))
            }
            "MapFallback" => {
                let handler = handler_arg(c)?;
                let path = c.str(0).unwrap_or("/{*path}").to_owned();
                Some(self.endpoint(w, vm, (frame, c, id), &["ANY".to_owned()], &path, &handler))
            }
            "MapGroup" => {
                let path = path_arg(w, frame, c, c.arg(0));
                Some(Val::Host(APP, w.below(id, path.map(|p| template(&p)))))
            }
            // The library's takes a block; this is the program's own.
            "UseEndpoints" if c.args.is_empty() => None,
            "UseEndpoints" | "UseMvc" | "UseWhen" | "MapWhen" => {
                if let Some(f) = c.last().filter(|v| v.is_fn()).cloned() {
                    vm.invoke(w, &f, vec![(None, Val::Host(APP, id))]);
                }
                Some(Val::Host(APP, id))
            }
            "Use" | "UseMiddleware" => {
                middleware(w, vm, c, id);
                Some(Val::Host(APP, id))
            }
            "RequireAuthorization" | "AllowAnonymous" => {
                w.guard(id, Guard::login(protect(c)?));
                Some(Val::Host(APP, id))
            }
            "AddEndpointFilter" => {
                filter(w, vm, c, id);
                Some(Val::Host(APP, id))
            }
            _ => known_endpoint(w, vm, frame, c, id).or_else(|| {
                // What is not known hands the application on, as they all do; a
                // method of the program still runs.
                if !vm.prog.functions(c.name, &frame.scope).is_empty() {
                    return None;
                }
                Some(if c.name.starts_with("Map") {
                    chain(w, id, None)
                } else {
                    Val::Host(APP, id)
                })
            }),
        }
    }

    /// Add a route for a handler, one for each method.
    fn endpoint(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        (frame, c, id): (&Frame, &CallIn<'_>, usize),
        methods: &[String],
        raw: &str,
        handler: &Val,
    ) -> Val {
        let path = template(raw);
        let mut names = path_names(&path);
        names.extend(w.names_around(id));
        let from = w.route_count(id);
        for method in methods {
            let at = At {
                names: &names,
                method,
                binding: Binding::Minimal,
                consumes: &[],
                services: &self.services,
            };
            let (mut reading, annos) = self.read(w, vm, handler, &at);
            add_constrained(w, &mut reading, raw);
            // Carter checks the body of `MapPost<T>` before the handler runs.
            if !c.types.is_empty() && matches!(c.name, "MapPost" | "MapPut" | "MapPatch") {
                reading
                    .replies
                    .push(with_body(Some(422), PROBLEM, problem(true)));
            }
            let spot = Spot {
                frame,
                node: id,
                line: c.line,
            };
            register(w, spot, (method, &path), handler, reading, None);
            if let Some(route) = w.last_route(id) {
                let scope = match handler {
                    Val::Fn(f) => f.frame.scope.clone(),
                    _ => frame.scope.clone(),
                };
                route.login = login(vm, &annos, &[], &scope);
                if let Val::Fn(f) = handler {
                    route.op.description = f.func().and_then(|f| f.doc.clone());
                }
                describe(vm, &mut route.op, &annos, &[], &scope);
            }
        }
        let k = w.keep(Kept {
            node: id,
            line: u32::try_from(from).unwrap_or(u32::MAX),
            ..Kept::default()
        });
        // Later groups add routes to the same router, so the end counts as well.
        w.kept[k].paths = vec![methods.len().to_string()];
        Val::Host(ADDED, k)
    }

    fn read(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        handler: &Val,
        at: &At<'_>,
    ) -> (Reading, Vec<Anno>) {
        let mut reading = Reading::new();
        let mut args: Args = Vec::new();
        for g in arguments(vm, handler) {
            bind(w, vm, &mut reading, &g, at);
            let val = vm.instance(w, &g.ty);
            args.push((None, val));
        }
        let (mut ran, val) = w.handle(vm, handler, None, args);
        let Val::Fn(f) = handler else {
            // Handled by something that is not code of this repository.
            reading.replies.push(untold(Some(200)));
            return (reading, Vec::new());
        };
        let declared = f.func().and_then(|func| {
            let ty = func
                .owner
                .as_ref()
                .map(|o| Type::plain(o))
                .unwrap_or_default();
            vm.result_type(func, &ty)
        });
        let is_void = declared
            .as_ref()
            .is_some_and(|t| matches!(unwrap(t).simple(), "void" | "Task" | "ValueTask"));
        let mut replies = if is_void {
            Vec::new()
        } else {
            answers(&w.schemas, vm, &val, STYLE)
        };
        if let Some(ty) = declared.as_ref().filter(|_| !is_void) {
            match typed_results(w, ty) {
                Some(list) => {
                    replies.retain(|r| !r.unknown || list.iter().any(|l| l.status == r.status));
                    overlay(&mut replies, list);
                }
                None => {
                    let open = is_response(unwrap(ty).simple());
                    refine(&mut replies, typed(&w.schemas, ty, STYLE), !open);
                }
            }
        }
        let wrote = !ran.replies.is_empty();
        if replies.is_empty() {
            // Nothing is returned, so what was written is all there is.
            ran.finish(Some(200));
        } else {
            ran.finish(None);
            if !wrote {
                // A status that was only set goes with what is returned.
                let set = std::mem::take(&mut ran.replies);
                if let [Reply { status, .. }] = set.as_slice() {
                    for r in replies.iter_mut().filter(|r| r.status == Some(200)) {
                        r.status = *status;
                    }
                }
            }
        }
        for reply in replies.into_iter().filter(|r| !wrote || !r.unknown) {
            reading.answer(reply);
        }
        reading.absorb(&ran);
        reading.take_request(&ran);
        reading.keys = ran.keys;
        reading.words = ran.words;
        let annos = match &f.code {
            Code::Func(func) => func.annos.clone(),
            Code::Lambda(l) => l.annos.clone(),
        };
        (reading, annos)
    }
}

/// A method given to `MapMethods`, which takes any word.
fn any_method(val: &Val) -> Option<String> {
    method_of(val).or_else(|| {
        let word = val.as_str()?.trim().to_uppercase();
        let fits = !word.is_empty() && word.chars().all(|c| c.is_ascii_uppercase() || c == '-');
        fits.then_some(word)
    })
}

/// The handler among the arguments: the last one that can be called.
fn handler_arg(c: &CallIn<'_>) -> Option<Val> {
    let last = c
        .args
        .iter()
        .rev()
        .map(|(_, v)| v)
        .find(|v| !matches!(v, Val::Str(_)))?;
    Some(last.clone())
}

/// `app.Map("/x", branch => branch.Run(...))` makes a branch of the pipeline.
fn is_branch(handler: &Val) -> bool {
    let Val::Fn(f) = handler else { return false };
    let [param] = f.params() else { return false };
    if let Some(ty) = &param.ty {
        return ty.simple() == "IApplicationBuilder";
    }
    let Code::Lambda(l) = &f.code else {
        return false;
    };
    let mut found = false;
    visit(&l.body, &mut |e| {
        if let Some(call) = e.as_call() {
            let on = call.recv.as_ref().and_then(Expr::as_name) == Some(param.name.as_str());
            found |= on && (call.name.starts_with("Use") || call.name == "Run");
        }
    });
    found
}

fn protect(c: &CallIn<'_>) -> Option<Login> {
    match c.name {
        "RequireAuthorization" => Some(Login::Need(Vec::new())),
        "AllowAnonymous" => Some(Login::Open),
        _ => None,
    }
}

/// `.WithName("x").Produces<T>(201)` after a route.
fn added(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, k: usize) {
    let kept = w.kept[k].clone();
    if kept.paths.is_empty() {
        // The chain after `MapControllers()`.
        if let (Some(login), Some(kind)) = (protect(c), kept.methods.first()) {
            let fact = Kept {
                login: Some(login),
                ..Kept::default()
            };
            note_fact(w, &format!("{kind}-login"), fact);
        }
        return;
    }
    let from = usize::try_from(kept.line).unwrap_or(usize::MAX);
    let count: usize = kept.paths.first().and_then(|n| n.parse().ok()).unwrap_or(1);
    let words: Vec<String> = c
        .args
        .iter()
        .flat_map(|(_, v)| v.items())
        .filter_map(|v| v.word())
        .collect();
    let first = words.first().cloned();
    let status = c.args.iter().find_map(|(_, v)| status_of(v));
    let ty = c.given_type();
    let mime = words
        .iter()
        .find_map(|m| mime_named(m).filter(|_| m.contains('/')));
    let reply = match c.name {
        "Produces" => Some(stated_reply(
            w,
            status.unwrap_or(200),
            ty.as_ref(),
            mime.as_deref(),
        )),
        "ProducesProblem" => status.map(|s| with_body(Some(s), PROBLEM, problem(false))),
        "ProducesValidationProblem" => Some(with_body(
            Some(status.unwrap_or(400)),
            PROBLEM,
            problem(true),
        )),
        _ => None,
    };
    let taken = ty
        .as_ref()
        .filter(|_| c.name == "Accepts")
        .map(|t| w.schemas.of(t));
    let guard = (c.name == "AddEndpointFilter")
        .then(|| read_filter(w, vm, c))
        .flatten();
    for route in w.routes_from(kept.node, from).iter_mut().take(count) {
        match c.name {
            "WithName" => route.op.operation_id.clone_from(&first),
            "WithSummary" => route.op.summary.clone_from(&first),
            "WithDescription" => route.op.description.clone_from(&first),
            "WithTags" => route.op.tags.extend(words.iter().cloned()),
            "ExcludeFromDescription" => route
                .op
                .notes
                .push("The code hides this operation from its documentation.".to_owned()),
            "RequireAuthorization" if route.login != Some(Login::Open) => {
                route.login = protect(c);
            }
            "AllowAnonymous" => route.login = protect(c),
            _ => {}
        }
        if let Some(reply) = &reply {
            overlay(&mut route.reading.replies, vec![reply.clone()]);
        }
        if let Some(schema) = &taken {
            let unknown = matches!(route.reading.request(), Request::None | Request::Unknown);
            if unknown {
                route.reading.body_unknown = false;
                route
                    .reading
                    .body(mime.as_deref().unwrap_or(JSON), schema.clone(), true);
            }
        }
        if let Some(guard) = &guard {
            route.guards.push(guard.clone());
        }
    }
}

// ---- middleware and filters ----

/// A filter given as a class or lambda, read for what it answers itself.
fn read_filter(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Guard> {
    let given = match c.types.first() {
        Some(ty) => {
            let class = vm.prog.class(&ty.name)?;
            Val::Obj(vm.injected(class, ty.clone()))
        }
        None => c.arg(0)?.clone(),
    };
    guard_of(w, vm, &given)
}

/// Read a filter: an object of the program or a lambda `(context, next)`.
pub(crate) fn guard_of(w: &mut Web<'_>, vm: &Vm<'_>, filter: &Val) -> Option<Guard> {
    let mut out = Reading::new();
    let mut take = |w: &Web<'_>, (ran, val): (Reading, Val)| {
        out.absorb(&ran);
        out.keys.extend(ran.keys);
        out.words.extend(ran.words);
        for reply in answers(&w.schemas, vm, &val, STYLE) {
            if reply.status.is_some_and(|s| s >= 300) {
                out.answer(reply);
            }
        }
    };
    match filter {
        Val::Fn(f) => {
            let mut args: Args = Vec::new();
            for (i, _) in f.params().iter().enumerate() {
                let first = Val::Typed(Type::plain("FilterContext"));
                args.push((None, if i == 0 { first } else { Val::Unknown }));
            }
            let ran = w.handle(vm, filter, None, args);
            take(w, ran);
        }
        Val::Obj(o) => {
            let names = [
                "InvokeAsync",
                "Invoke",
                "OnAuthorization",
                "OnAuthorizationAsync",
                "OnActionExecuting",
                "OnActionExecutionAsync",
                "OnResourceExecuting",
                "OnResourceExecutionAsync",
                "PreProcessAsync",
                "OnPageHandlerExecuting",
                // Web API 2, MVC 5 and ServiceStack.
                "IsAuthorized",
                "AuthorizeCore",
                "HandleUnauthorizedRequest",
                "Execute",
                "ExecuteAsync",
            ];
            for name in names {
                let count = if name.starts_with("Execute") { 3 } else { 1 };
                let Some((func, _)) = vm.prog.find_method(&o.ty, name, count) else {
                    continue;
                };
                if func.body.is_none() {
                    continue;
                }
                let args: Args = func
                    .params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let ty = p.ty.clone().unwrap_or_default();
                        let val = if i == 0 || name.starts_with("Execute") {
                            vm.instance(w, &ty)
                        } else {
                            Val::Unknown
                        };
                        (None, val)
                    })
                    .collect();
                let ran = w.handle_method(vm, &func, filter.clone(), args);
                take(w, ran);
            }
        }
        _ => return None,
    }
    // The library's part of it turns away what does not pass.
    if let Val::Obj(o) = filter {
        if vm
            .prog
            .ancestor(&o.class, &["AuthorizeAttribute"])
            .is_some()
        {
            out.answer(empty(401));
        }
    }
    // What it lets through is the endpoint's own answer.
    out.replies.retain(|r| r.status.is_some_and(|s| s >= 300));
    let guard = Guard::read(out, None);
    guard.matters().then_some(guard)
}

fn filter(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, id: usize) {
    if let Some(guard) = read_filter(w, vm, c) {
        w.guard(id, guard);
    }
}

fn middleware(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, id: usize) {
    let given = match (c.types.first(), c.arg(0)) {
        (Some(ty), _) => vm
            .prog
            .class(&ty.name)
            .map(|class| Val::Obj(vm.injected(class, ty.clone()))),
        (None, Some(Val::Type(ty))) => vm
            .prog
            .class(&ty.name)
            .map(|class| Val::Obj(vm.injected(class, ty.clone()))),
        (None, Some(v @ Val::Fn(f))) => {
            // `Use(next => context => ...)` is not read further.
            if f.params().len() < 2 {
                return;
            }
            let args = vec![(None, Val::Host(CTX, 0)), (None, Val::Unknown)];
            let (mut ran, _) = w.handle(vm, v, None, args);
            ran.replies.retain(|r| r.status.is_some_and(|s| s >= 300));
            let guard = Guard::read(ran, None);
            // Only one that turns requests away says something of every route.
            if guard.login.is_some() {
                w.guard(id, guard);
            }
            return;
        }
        _ => None,
    };
    if let Some(guard) = given.and_then(|g| guard_of(w, vm, &g)) {
        if guard.login.is_some() {
            w.guard(id, guard);
        }
    }
}

// ---- endpoints the framework brings ----

fn plain(
    w: &mut Web<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    id: usize,
    (method, path): (&str, &str),
    reading: Reading,
) -> Val {
    let from = w.route_count(id);
    let spot = Spot {
        frame,
        node: id,
        line: c.line,
    };
    register(
        w,
        spot,
        (method, &template(path)),
        &Val::Unknown,
        reading,
        None,
    );
    let k = w.keep(Kept {
        node: id,
        line: u32::try_from(from).unwrap_or(u32::MAX),
        paths: vec!["1".to_owned()],
        ..Kept::default()
    });
    Val::Host(ADDED, k)
}

fn sends(status: i64, mime: &str) -> Reading {
    let mut out = Reading::new();
    let schema = if mime == BINARY {
        json!({"type": "string", "format": "binary"})
    } else {
        text()
    };
    out.replies.push(with_body(Some(status), mime, schema));
    out
}

fn known_endpoint(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    id: usize,
) -> Option<Val> {
    let path = c.str(0);
    Some(match c.name {
        "MapHealthChecks" => {
            let path = path_arg(w, frame, c, c.arg(0))?;
            let mut reading = sends(200, TEXT);
            reading.replies.push(with_body(Some(503), TEXT, text()));
            plain(w, frame, c, id, ("ANY", &path), reading)
        }
        "MapFallbackToFile" | "MapFallbackToPage" => {
            let given = path.filter(|_| c.args.len() > 1);
            let path = given.unwrap_or("/{*path}").to_owned();
            plain(w, frame, c, id, ("GET", &path), sends(200, HTML))
        }
        "MapOpenApi" => {
            let path = path.unwrap_or("/openapi/{documentName}.json").to_owned();
            let mut reading = Reading::new();
            reading
                .replies
                .push(with_body(Some(200), JSON, json!({"type": "object"})));
            plain(w, frame, c, id, ("GET", &path), reading)
        }
        "MapMetrics" | "MapPrometheusScrapingEndpoint" => {
            let path = path.unwrap_or("/metrics").to_owned();
            plain(w, frame, c, id, ("GET", &path), sends(200, TEXT))
        }
        "MapIdentityApi" => {
            for (method, path, login) in IDENTITY {
                let mut reading = Reading::new();
                reading.body_unknown = *method == "POST";
                reading.replies.push(untold(Some(200)));
                plain(w, frame, c, id, (method, path), reading);
                if let Some(route) = w.last_route(id) {
                    route.login = Some(if *login {
                        Login::Need(Vec::new())
                    } else {
                        Login::Open
                    });
                }
            }
            Val::Host(APP, id)
        }
        "MapControllers" => mapped(w, id, "controllers"),
        "MapRazorPages" => mapped(w, id, "pages"),
        "MapCarter" => {
            mapped(w, id, "carter");
            Val::Host(APP, id)
        }
        "MapControllerRoute" | "MapAreaControllerRoute" | "MapRoute" => {
            conventional(w, frame, c);
            mapped(w, id, "controllers")
        }
        "MapDefaultControllerRoute" | "UseMvcWithDefaultRoute" => {
            note_fact(
                w,
                "conventional",
                Kept {
                    paths: vec!["{controller=Home}/{action=Index}/{id?}".to_owned()],
                    line: c.line,
                    ..Kept::default()
                },
            );
            mapped(w, id, "controllers")
        }
        "UsePathBase" => {
            let below = path.unwrap_or("a path worked out at run time");
            w.note(&format!(
                "The application can also be reached below {below} (UsePathBase)."
            ));
            Val::Host(APP, id)
        }
        "MapHub" | "MapGrpcService" | "MapBlazorHub" | "MapRazorComponents" | "MapReverseProxy"
        | "MapStaticAssets" => {
            w.note(&format!(
                "{} adds endpoints that are not listed as operations.",
                c.name
            ));
            Val::Unknown
        }
        // An extension of a library that is not part of the repository.
        name if name.starts_with("Map")
            && name.len() > 3
            && vm.prog.functions(name, &frame.scope).is_empty() =>
        {
            w.need(
                &frame.file(),
                c.line,
                &format!("{name}(...)"),
                "This call may add routes, but its code is not in this repository.",
            );
            Val::Unknown
        }
        _ => return None,
    })
}

/// What `MapIdentityApi` adds, and whether it needs a login.
const IDENTITY: &[(&str, &str, bool)] = &[
    ("POST", "/register", false),
    ("POST", "/login", false),
    ("POST", "/refresh", false),
    ("GET", "/confirmEmail", false),
    ("POST", "/resendConfirmationEmail", false),
    ("POST", "/forgotPassword", false),
    ("POST", "/resetPassword", false),
    ("POST", "/manage/2fa", true),
    ("GET", "/manage/info", true),
    ("POST", "/manage/info", true),
];

/// `MapControllerRoute(name: "x", pattern: "{controller}/{action}", defaults: new { ... })`
/// and the older `MapRoute(name, template, defaults)`.
fn conventional(w: &mut Web<'_>, frame: &Frame, c: &CallIn<'_>) {
    let area = matches!(c.name, "MapAreaControllerRoute");
    let at = if area { 2 } else { 1 };
    let pattern = ["pattern", "template", "url", "routeTemplate"]
        .iter()
        .find_map(|n| c.named(n))
        .or_else(|| c.arg(at).filter(|v| matches!(v, Val::Str(_))));
    let Some(pattern) = pattern.and_then(Val::as_str).map(str::to_owned) else {
        path_arg(w, frame, c, None);
        return;
    };
    let defaults = c.named("defaults").or_else(|| c.arg(at + 1));
    let mut vals = vec![Val::Host(FACT, 0)];
    vals.extend(defaults.cloned());
    let kind = if c.name == "MapHttpRoute" {
        "http"
    } else {
        "conventional"
    };
    let area = area
        .then(|| c.named("areaName").or_else(|| c.arg(1)))
        .flatten();
    w.keep(Kept {
        text: Some(kind.to_owned()),
        vals,
        methods: area.and_then(Val::word).into_iter().collect(),
        paths: vec![pattern],
        line: c.line,
        ..Kept::default()
    });
}

// ---- services ----

fn services_call(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    let same = Some(Val::Host(SERVICES, 0));
    // A method of the program that extends the collection.
    if !vm.prog.functions(c.name, &frame.scope).is_empty() {
        return None;
    }
    if let Some((name, scheme)) = added_scheme(c.name) {
        let name = c
            .args
            .iter()
            .find_map(|(_, v)| scheme_name(v))
            .unwrap_or_else(|| name.to_owned());
        add_scheme(w, &name, scheme);
    }
    match c.name {
        "AddScheme" => {
            if let Some(name) = c.arg(0).and_then(scheme_name) {
                for scheme in custom(w, vm, c) {
                    add_scheme(w, &name, scheme);
                }
            }
            return same;
        }
        "AddIdentityApiEndpoints" => {
            add_scheme(w, "Identity.Bearer", Scheme::Bearer);
            return same;
        }
        "AddApiVersioning" => note_fact(w, "versions", Kept::default()),
        "AddFallbackPolicy" | "SetFallbackPolicy" => {
            everywhere(w);
            return same;
        }
        _ => {}
    }
    // Options are set in a lambda, which may name the cookie or a policy.
    for f in c.args.iter().map(|(_, v)| v).filter(|v| v.is_fn()) {
        if let Val::Fn(closure) = f {
            if closure.params().len() == 1 {
                let options = Val::Typed(Type::plain("Options"));
                vm.invoke(w, f, vec![(None, options)]);
            }
        }
    }
    same
}

pub(crate) fn add_scheme(w: &mut Web<'_>, name: &str, scheme: Scheme) {
    let list = w.providers.entry(name.to_owned()).or_default();
    if !list.contains(&scheme) {
        list.push(scheme.clone());
    }
    if !w.schemes.contains(&scheme) {
        w.schemes.push(scheme);
    }
}

/// How a handler of the program checks a login: the header or cookie it reads.
fn custom(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Vec<Scheme> {
    let handler = c.types.last().or_else(|| match c.last() {
        Some(Val::Type(t)) => Some(t),
        _ => None,
    });
    let Some(ty) = handler else { return Vec::new() };
    let Some(class) = vm.prog.class(&ty.name) else {
        return Vec::new();
    };
    let Some((func, _)) = vm.prog.find_method(ty, "HandleAuthenticateAsync", 0) else {
        return Vec::new();
    };
    let this = Val::Obj(vm.injected(class, ty.clone()));
    let (reading, _) = w.handle_method(vm, &func, this, Vec::new());
    if reading.words.contains("basic") {
        return vec![Scheme::Basic];
    }
    let is_auth =
        |s: &Scheme| matches!(s, Scheme::Header(h) if h.eq_ignore_ascii_case("authorization"));
    if reading.words.contains("bearer") || reading.keys.iter().any(is_auth) {
        return vec![Scheme::Bearer];
    }
    if !reading.keys.is_empty() {
        return reading.keys;
    }
    // Not named like a credential, yet read by nothing but the login.
    let mut out: Vec<Scheme> = Vec::new();
    for p in &reading.params {
        match p.place {
            Place::Header => out.push(Scheme::Header(p.name.clone())),
            Place::Query => out.push(Scheme::Query(p.name.clone())),
            Place::Cookie => out.push(Scheme::Cookie(p.name.clone())),
            Place::Path => {}
        }
    }
    out.truncate(1);
    out
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn groups_filters_and_typed_results() {
        let api = dotnet(&[(
            "Program.cs",
            r#"
using Microsoft.AspNetCore.Http.HttpResults;
using Microsoft.AspNetCore.Mvc;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddAuthentication().AddJwtBearer();
builder.Services.AddAuthorization();
var app = builder.Build();

app.MapGet("/", () => "up");
var api = app.MapGroup("/api").RequireAuthorization();
api.MapTents();
app.MapMethods("/ping", new[] { "GET", "HEAD" }, () => Results.NoContent());
app.MapPost("/jobs/{id:int}:cancel", (int id) => Results.Accepted());
app.Run();

public record Tent(int Id, string Name);
public record NewTent(string Name);

public static class TentRoutes
{
    public static RouteGroupBuilder MapTents(this RouteGroupBuilder group)
    {
        var tents = group.MapGroup("tents");
        tents.MapGet("", ListTents).AllowAnonymous();
        tents.MapGet("{id:guid}", async Task<Results<Ok<Tent>, NotFound>> (Guid id, TentStore store) =>
        {
            var tent = await store.Find(id);
            return tent is null ? TypedResults.NotFound() : TypedResults.Ok(tent);
        });
        tents.MapPost("/", (NewTent tent, [FromHeader(Name = "X-Trace")] string trace) =>
            TypedResults.Created($"/tents/1", new Tent(1, tent.Name)));
        return group;
    }

    static List<Tent> ListTents([FromQuery] int page, string? name) => new();
}

public class TentStore { public Task<Tent?> Find(Guid id) => null; }
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /",
                "GET /api/tents",
                "GET /api/tents/{id}",
                "GET /ping",
                "HEAD /ping",
                "POST /api/tents",
                "POST /jobs/{id}:cancel",
            ]
        );
        assert_eq!(statuses(api.op("GET /")), ["200 text/plain string"]);
        assert_eq!(auth(api.op("GET /")), "none");
        let list = api.op("GET /api/tents");
        assert_eq!(params(list), ["query name string", "query page integer!"]);
        assert_eq!(statuses(list), ["200 application/json array"]);
        assert_eq!(auth(list), "none");
        let one = api.op("GET /api/tents/{id}");
        assert_eq!(params(one), ["path id string!"]);
        assert_eq!(statuses(one), ["200 application/json Tent", "404"]);
        assert_eq!(auth(one), "bearer");
        let add = api.op("POST /api/tents");
        assert_eq!(params(add), ["header X-Trace string!"]);
        assert_eq!(body(add), "application/json NewTent!");
        assert_eq!(statuses(add), ["201 application/json Tent"]);
        assert_eq!(
            params(api.op("POST /jobs/{id}:cancel")),
            ["path id integer!"]
        );
    }

    #[test]
    fn extension_blocks_conditions_and_statuses_set_by_hand() {
        let api = dotnet(&[(
            "Program.cs",
            r#"
var app = WebApplication.CreateBuilder(args).Build();
app.MapMoons();
#if DEBUG
app.MapGet("/debug", () => new { Up = true });
#endif
app.MapPut("/moons/{id}", (string id, HttpContext http) =>
{
    if (id == "") return Results.BadRequest("no id");
    http.Response.Headers["X-Moon"] = id;
    return Results.Json(new Moon(id), statusCode: 202);
});
app.MapPost("/raw", async (HttpContext http) =>
{
    var moon = await http.Request.ReadFromJsonAsync<Moon>();
    http.Response.StatusCode = 201;
    await http.Response.WriteAsJsonAsync(moon);
});
app.Run();

public record Moon(string Id);

public static class Moons
{
    extension(IEndpointRouteBuilder app)
    {
        public void MapMoons()
        {
            app.MapGet("/moons", (HttpContext http) =>
            {
                http.Response.StatusCode = 206;
                return new[] { new Moon("a") };
            });
        }
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["GET /debug", "GET /moons", "POST /raw", "PUT /moons/{id}"]
        );
        assert_eq!(
            statuses(api.op("GET /debug")),
            ["200 application/json object"]
        );
        assert_eq!(
            statuses(api.op("GET /moons")),
            ["206 application/json array"]
        );
        assert_eq!(
            statuses(api.op("PUT /moons/{id}")),
            ["202 application/json Moon", "400 application/json string"]
        );
        let raw = api.op("POST /raw");
        assert_eq!(body(raw), "application/json Moon!");
        assert_eq!(statuses(raw), ["201 application/json Moon"]);
    }

    #[test]
    fn carter_modules_and_paths_made_at_run_time() {
        let api = dotnet(&[
            (
                "Program.cs",
                r#"
using Carter;
var builder = WebApplication.CreateBuilder(args);
builder.Services.AddCarter();
var app = builder.Build();
app.MapCarter();
app.MapGet(LoadPath(), () => "x");
app.Run();
"#,
            ),
            (
                "Kites.cs",
                r#"
using Carter;
namespace Sky;

public class KiteModule : CarterModule
{
    public KiteModule() : base("/kites") { }

    public override void AddRoutes(IEndpointRouteBuilder app)
    {
        app.MapGet("/{id}", (int id) => Results.Ok(new Kite(id)));
        app.MapDelete("/{id}", (int id) => Results.NoContent());
    }
}

public class HealthModule : ICarterModule
{
    public void AddRoutes(IEndpointRouteBuilder app) => app.MapGet("/health", () => Results.Ok());
}

public record Kite(int Id);
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            ["DELETE /kites/{id}", "GET /health", "GET /kites/{id}"]
        );
        let one = api.op("GET /kites/{id}");
        assert_eq!(one.framework, "carter");
        assert_eq!(statuses(one), ["200 application/json Kite"]);
        assert_eq!(api.needs(), ["Program.cs:7"]);
    }
}
