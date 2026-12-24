//! JAX-RS resources: Jersey, RESTEasy, Quarkus REST, Dropwizard and Helidon MP.

use std::rc::Rc;

use super::docs;
use super::Builds;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{
    add_reply, empty, mime_named, Reading, BINARY, FORM, MULTIPART, TEXT,
};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::room::{spent, Inside};
use crate::langs::oo::routes::{join, Dialect, Guard, Kept, Login, Origin, Rule, Web};
use crate::langs::oo::schema::{is_file, unwrap};
use crate::langs::oo::status::status_of;
use crate::langs::oo::text::header_case;
use crate::model::{Place, Scheme};

const VERBS: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];
const ASYNC: &str = "jaxrs.async";
const JERSEY: &str = "jaxrs.jersey";
/// A resource put together in code, one method of it, and a folder of files.
const RESOURCE: &str = "jaxrs.resource";
const METHOD: &str = "jaxrs.method";
const ASSETS: &str = "jaxrs.assets";

/// Parameters filled in from something that is not in the request.
const GIVEN: &[&str] = &[
    "UriInfo",
    "HttpHeaders",
    "SecurityContext",
    "Request",
    "HttpServerRequest",
    "HttpServerResponse",
    "RoutingContext",
    "SseEventSink",
    "Sse",
    "AsyncResponse",
    "Continuation",
    "Providers",
    "HttpServletRequest",
    "HttpServletResponse",
    "ServletContext",
    "ServletConfig",
    "Configuration",
    "Application",
    "ResourceContext",
    "ResourceInfo",
    "ContainerRequestContext",
    "ServerRequest",
    "Principal",
    "SecurityIdentity",
    "JsonWebToken",
];

/// Where Dropwizard, Jersey and embedded servers say below which path the
/// resources are.
pub(crate) struct Setup;

impl Dialect for Setup {
    fn packages(&self) -> &[&str] {
        &[
            "io.dropwizard",
            "org.glassfish.jersey",
            "org.jboss.resteasy",
            "org.apache.cxf",
        ]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "setUrlPattern",
            "createHttpServer",
            "createServer",
            "addServlet",
            "createHttp2Server",
            "registerResources",
            "addBundle",
        ]
    }

    fn create(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        ty: &Type,
        args: &Args,
        line: u32,
    ) -> Option<Val> {
        // `new AssetsBundle("/assets", "/static")`
        if ty.simple() != "AssetsBundle" {
            return None;
        }
        let path = args.get(1).or(args.first()).map(|(_, v)| v);
        let path = path.map_or(Some("/assets"), Val::as_str)?.to_owned();
        let node = w.node("dropwizard", Origin::Made);
        files(w, Spot { frame, node, line }, &path);
        w.keep(Kept {
            node,
            text: Some(frame.file().to_string()),
            vals: vec![Val::Host(ASSETS, 0)],
            ..Kept::default()
        });
        Some(Val::Unknown)
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        match ty.simple() {
            "AsyncResponse" => Some(Val::Host(ASYNC, 0)),
            "JerseyEnvironment" => Some(Val::Host(JERSEY, 0)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if let Some(v) = built(w, vm, frame, c) {
            return Some(v);
        }
        if let Some(Val::Host(ASYNC, _)) = c.recv {
            if c.name == "resume" {
                match c.arg(0)? {
                    Val::Null => w.now()?.send_nothing(204),
                    v if is_error(vm, v) => {
                        for throw in w.throw_of(vm, v) {
                            w.now()?.thrown(throw);
                        }
                    }
                    v => w.answer_with(vm, v, STYLE),
                }
            }
            return Some(Val::Null);
        }
        let path = match c.name {
            "setUrlPattern" => {
                if c.str(0).is_none() {
                    w.open_front(&frame.file(), c.line, c.name);
                }
                c.str(0).map(str::to_owned)
            }
            "addServlet" => {
                let named: Vec<String> = c.args.iter().filter_map(|(_, v)| type_word(v)).collect();
                let text = named.join(" ");
                let ours = [
                    "ServletContainer",
                    "HttpServletDispatcher",
                    "HttpServlet30Dispatcher",
                ];
                ours.iter()
                    .any(|n| text.contains(n))
                    .then(|| {
                        c.args
                            .iter()
                            .rev()
                            .find_map(|(_, v)| v.as_str())
                            .map(str::to_owned)
                    })
                    .flatten()
            }
            "createHttpServer" | "createServer" | "createHttp2Server" => {
                let owner = c.recv.and_then(type_word)?;
                if !owner.contains("Factory") {
                    return None;
                }
                url_in(c.arg(0)?).map(|url| {
                    let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
                    rest.find('/')
                        .map_or(String::new(), |at| rest[at..].to_owned())
                })
            }
            _ => return None,
        }?;
        let path = path.trim_end_matches('*').trim_end_matches('/').to_owned();
        w.keep(Kept {
            text: Some(path),
            vals: vec![Val::Host(JERSEY, 0)],
            ..Kept::default()
        });
        Some(Val::Unknown)
    }
}

/// Jersey's resources put together in code:
/// `Resource.builder("x").addMethod("GET").handledBy(...)`.
fn built(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    let new = |w: &mut Web<'_>, up: Option<usize>, path: Option<String>| {
        let node = match up {
            Some(up) => w.below(up, path.clone()),
            None => w.node("jersey", Origin::Made),
        };
        let k = w.keep(Kept {
            node,
            paths: path.into_iter().collect(),
            text: Some(frame.file().to_string()),
            vals: vec![Val::Host(RESOURCE, 0)],
            ..Kept::default()
        });
        Some(Val::Host(RESOURCE, k))
    };
    match c.recv {
        _ if c.name == "registerResources" => {
            for (_, v) in c.args {
                for k in hosts_in(v, RESOURCE) {
                    w.kept[k].flag = true;
                }
            }
            None
        }
        Some(Val::Sym(s)) if !s.is_call && s.name == "Resource" && c.name == "builder" => {
            let path = match c.arg(0) {
                Some(Val::Type(_)) => return None,
                None => Some(String::new()),
                path => path_arg(w, frame, c, path),
            };
            new(w, None, path)
        }
        Some(Val::Host(RESOURCE, k)) => {
            let (k, node) = (*k, w.kept[*k].node);
            match c.name {
                "path" => w.kept[k].paths = path_arg(w, frame, c, c.arg(0)).into_iter().collect(),
                "addChildResource" => {
                    let path = path_arg(w, frame, c, c.arg(0));
                    // Below an unknown path, which was pointed at already.
                    let path = path.filter(|_| !w.kept[k].paths.is_empty());
                    return new(w, Some(node), path);
                }
                "addMethod" => {
                    let method = c.arg(0).and_then(method_of).into_iter().collect();
                    let m = w.keep(Kept {
                        node: k,
                        methods: method,
                        ..Kept::default()
                    });
                    return Some(Val::Host(METHOD, m));
                }
                _ => {}
            }
            Some(Val::Host(RESOURCE, k))
        }
        Some(Val::Host(METHOD, m)) => {
            match c.name {
                "produces" => {
                    w.kept[*m].text = c.arg(0).and_then(Val::word).and_then(|t| mime_named(&t));
                }
                "handledBy" => handled(w, vm, frame, c, *m),
                _ => {}
            }
            Some(Val::Host(METHOD, *m))
        }
        _ => None,
    }
}

/// The inflector that answers one method of such a resource.
fn handled(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, m: usize) {
    let method = w.kept[m].clone();
    let of = w.kept[method.node].clone();
    let (Some(verb), Some(handler), false) =
        (method.methods.first(), c.arg(0), of.paths.is_empty())
    else {
        return;
    };
    let handler = match handler {
        Val::Obj(o) => match vm.prog.find_method(&o.ty, "apply", 1) {
            Some((func, _)) => vm.method_value(handler, &func),
            None => return,
        },
        other => other.clone(),
    };
    let request = vm.instance(w, &Type::plain("ContainerRequestContext"));
    let (mut reading, val) = w.handle(vm, &handler, None, vec![(None, request)]);
    for mut reply in answers(&w.schemas, vm, &val, STYLE) {
        if reply.schema.is_some() || reply.unknown {
            reply.mime = method.text.clone().or(reply.mime);
        }
        reading.answer(reply);
    }
    let spot = Spot {
        frame,
        node: of.node,
        line: c.line,
    };
    register(w, spot, (verb, ""), &handler, reading, None);
}

fn type_word(v: &Val) -> Option<String> {
    if spent() {
        return None;
    }
    match v {
        Val::Type(t) | Val::Typed(t) => Some(t.simple().to_owned()),
        Val::Sym(s) => {
            let inner: Vec<String> = s.args.iter().filter_map(|(_, v)| type_word(v)).collect();
            Some(format!("{} {}", s.name, inner.join(" ")))
        }
        _ => None,
    }
}

/// The address inside `URI.create("http://localhost:8080/api/")`.
fn url_in(v: &Val) -> Option<String> {
    if spent() {
        return None;
    }
    match v {
        Val::Str(s) if s.contains("://") => Some(s.clone()),
        Val::Sym(s) => s
            .args
            .iter()
            .find_map(|(_, v)| url_in(v))
            .or_else(|| s.recv.as_ref().and_then(url_in)),
        _ => None,
    }
}

fn is_error(vm: &Vm<'_>, v: &Val) -> bool {
    match v {
        Val::Sym(s) => s.name.ends_with("Exception"),
        other => vm
            .type_of(other)
            .is_some_and(|t| t.simple().ends_with("Exception") || t.simple() == "Throwable"),
    }
}

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: Some(204),
    absent: Some(404),
};

/// Which of the frameworks runs the resources.
fn framework(prog: &Program) -> &'static str {
    if prog.uses(&["io.quarkus", "org.jboss.resteasy.reactive"]) {
        "quarkus"
    } else if prog.uses(&["io.dropwizard"]) {
        "dropwizard"
    } else if prog.uses(&["io.helidon"]) {
        "helidon"
    } else {
        "jersey"
    }
}

/// Settings in front of the application path. Only Quarkus' own come here as
/// they also move its other routes.
pub(crate) fn base(prog: &Program, file: &str) -> Option<String> {
    let keys = ["quarkus.http.root-path", "quarkus.servlet.context-path"];
    prog.config.first(file, &keys)
}

/// A router with the resources of the module a file belongs to.
pub(crate) fn node_of(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds, file: &str) -> usize {
    let name = framework(vm.prog);
    let path = application_path(w, vm, name, builds, file);
    let node = w.node(name, Origin::Made);
    w.nodes[node].prefix = path;
    bound_filters(w, vm, node);
    node
}

/// The path below which the resources of a module are.
fn application_path(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    name: &str,
    builds: &Builds,
    file: &str,
) -> String {
    let config = &vm.prog.config;
    let module = crate::langs::oo::config::module_of(file);
    let near = |f: &str| crate::langs::oo::config::module_of(f) == module;
    let classes = vm.prog.annotated(&["ApplicationPath"]);
    let chosen = classes
        .iter()
        .find(|c| near(&c.file))
        .or_else(|| classes.first().filter(|_| classes.len() == 1));
    if let Some(class) = chosen {
        let path = vm.prog.scope_of(class).and_then(|scope| {
            let a = anno(&class.annos, "ApplicationPath")?;
            texts(vm, a.value(), &scope).ok()?.first().cloned()
        });
        if let Some(path) = path {
            return path;
        }
        w.open_front(&class.file, class.line, "@ApplicationPath");
    }
    let set = match name {
        "quarkus" => config.first(
            file,
            &[
                "quarkus.rest.path",
                "quarkus.resteasy-reactive.path",
                "quarkus.resteasy.path",
            ],
        ),
        "dropwizard" => {
            let context = dropwizard_context(vm, file);
            let root = config
                .get(file, "server.rootPath")
                .map(|p| p.trim_end_matches('*').to_owned());
            (context.is_some() || root.is_some())
                .then(|| join(&context.unwrap_or_default(), &root.unwrap_or_default()))
        }
        _ => config.first(
            file,
            &[
                "spring.jersey.application-path",
                "resteasy.servlet.mapping.prefix",
            ],
        ),
    };
    let in_code = || {
        let kept = w
            .kept
            .iter()
            .filter(|k| matches!(k.vals.first(), Some(Val::Host(JERSEY, _))));
        kept.filter_map(|k| k.text.clone()).next()
    };
    set.or_else(in_code)
        .or_else(|| builds.servlet_path(file))
        .unwrap_or_default()
}

/// The path of everything a Dropwizard server serves.
fn dropwizard_context(vm: &Vm<'_>, file: &str) -> Option<String> {
    let config = &vm.prog.config;
    let simple = config
        .get(file, "server.type")
        .is_some_and(|t| t == "simple");
    config
        .get(file, "server.applicationContextPath")
        .or_else(|| simple.then(|| "/application".to_owned()))
}

/// The method an annotated method answers, when it does.
fn verb_of(annos: &[Anno]) -> Option<String> {
    annos.iter().find_map(|a| {
        if a.name == "HttpMethod" {
            return a.value().and_then(Expr::as_str);
        }
        VERBS.contains(&a.name.as_str()).then(|| a.name.clone())
    })
}

fn path_of(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Result<Option<String>, u32> {
    match anno(annos, "Path") {
        Some(a) => Ok(Some(
            texts(vm, a.value(), scope)?
                .first()
                .cloned()
                .unwrap_or_default(),
        )),
        None => Ok(None),
    }
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    if !vm.prog.uses(&["jakarta.ws.rs", "javax.ws.rs"]) {
        return;
    }
    let name = framework(vm.prog);
    docs::schemes(w, vm);
    logins(w, vm, name, builds);
    permissions(w, vm, name);
    let mut nodes: Vec<(String, usize)> = Vec::new();
    let mut resources = Vec::new();
    for class in vm.prog.all_classes() {
        if class.fq.contains('#') || matches!(class.kind, Kind::Annotation | Kind::Enum) {
            continue;
        }
        providers(w, vm, &class);
        let mut path = None;
        let mut client = false;
        for (at, _) in vm.prog.lineage(&Type::plain(&class.fq)) {
            let Some(scope) = vm.prog.scope_of(&at) else {
                continue;
            };
            client |= has_anno(&at.annos, &["RegisterRestClient", "RegisterProvider"]);
            let ours = |p: &str| scope.unit.imports_from(p);
            if path.is_none() && (ours("jakarta.ws.rs") || ours("javax.ws.rs")) {
                match path_of(vm, &at.annos, &scope) {
                    Ok(p) => path = path.or(p),
                    Err(line) => {
                        w.need(
                            &at.file,
                            line,
                            "@Path",
                            "The path of this class is worked out at run time.",
                        );
                    }
                }
            }
        }
        let Some(path) = path else { continue };
        if class.is_abstract() {
            // An interface nobody implements here describes another service, or
            // its code is generated.
            let ours = vm
                .prog
                .subclasses(&class.fq)
                .iter()
                .any(|c| !c.is_abstract());
            if class.kind == Kind::Interface && !ours && !client {
                w.need(
                    &class.file,
                    class.line,
                    &format!("interface {}", class.name),
                    "No class of this repository implements these routes.",
                );
            }
            continue;
        }
        resources.push((class, path));
    }
    let mut node_for = |w: &mut Web<'_>, file: &str| {
        let app = application_path(w, vm, name, builds, file);
        if let Some((_, n)) = nodes.iter().find(|(a, _)| *a == app) {
            return *n;
        }
        let n = w.node(name, Origin::Made);
        w.nodes[n].prefix.clone_from(&app);
        bound_filters(w, vm, n);
        nodes.push((app, n));
        n
    };
    for (class, path) in &resources {
        let node = node_for(w, &class.file);
        let place = Below {
            node,
            depth: 0,
            given: Reading::new(),
        };
        resource(w, vm, &place, class, path);
    }
    for k in w.kept.clone() {
        match (k.vals.first(), &k.text) {
            (Some(Val::Host(RESOURCE, _)), Some(file)) if k.flag => {
                if let Some(path) = k.paths.first() {
                    let node = node_for(w, file);
                    w.mount(k.node, node, Some(path.clone()), Vec::new());
                }
            }
            (Some(Val::Host(ASSETS, _)), Some(file)) => {
                w.nodes[k.node].prefix = dropwizard_context(vm, file).unwrap_or_default();
            }
            _ => {}
        }
    }
}

/// Where the routes of a class are added.
struct Below {
    node: usize,
    /// How many locators led here, and the parameters they read.
    depth: usize,
    given: Reading,
}

/// The routes of a class, with `path` in front.
fn resource(w: &mut Web<'_>, vm: &Vm<'_>, below: &Below, class: &Rc<Class>, path: &str) {
    let node = below.node;
    let quarkus = w.nodes[node].framework == "quarkus";
    let mut class_annos = Vec::new();
    for (at, _) in vm.prog.lineage(&Type::plain(&class.fq)) {
        if let Some(scope) = vm.prog.scope_of(&at) {
            class_annos.extend(expand(vm, &at.annos, &scope));
        }
    }
    let mapped = |a: &[Anno]| verb_of(a).is_some() || has_anno(a, &["Path"]);
    for action in actions(vm, class, &mapped) {
        let own = action.annos(vm);
        let inner = match path_of(vm, &own, &action.scope) {
            Ok(p) => p.unwrap_or_default(),
            Err(line) => {
                let reason = "The path of this route is worked out at run time.";
                w.need(&action.told.file, line, &action.func.name, reason);
                continue;
            }
        };
        let full = join(path, &inner);
        let Some(method) = verb_of(&own) else {
            locate(w, vm, below, class, &action, &full);
            continue;
        };
        let consumes = media(vm, "Consumes", &own, &class_annos, &action.scope);
        let produces = media(vm, "Produces", &own, &class_annos, &action.scope);
        let mut reading = below.given.copy();
        fields(w, vm, &mut reading, class, &full);
        let mut login = None;
        let mut waits = false;
        for mut g in action.params(vm) {
            // Kotlin cannot call the method without a value.
            if action.scope.unit.tongue == Tongue::Kotlin
                && !g.is_optional()
                && has_anno(&g.annos, &["FormParam", "FormDataParam", "RestForm"])
                && !has_anno(&g.annos, &["DefaultValue"])
            {
                g.annos.push(Anno {
                    name: "NotNull".to_owned(),
                    types: Vec::new(),
                    args: Vec::new(),
                    line: 0,
                });
            }
            waits |= g.ty.simple() == "AsyncResponse";
            if has_anno(&g.annos, &["Auth"]) {
                login = Some(Login::Need(Vec::new()));
                continue;
            }
            parameter(w, vm, &mut reading, &g, (&full, &consumes));
        }
        // Another content type is turned down.
        let form = |m: &str| m == FORM || m == MULTIPART;
        if reading.bodies.iter().any(|b| form(&b.mime)) && (quarkus || !consumes.is_empty()) {
            reading.need_body();
        }
        let status = anno(&own, "ResponseStatus")
            .and_then(|a| status_of(&vm.constant(a.value()?, &action.scope)));
        let style = Style {
            status: status.unwrap_or(200),
            nothing: if waits { None } else { status.or(Some(204)) },
            ..STYLE
        };
        let (mut reading, _) = run(w, vm, class, &action, reading, style);
        if gives_back(&action) {
            reading.replies.push(empty(204));
        }
        let mut route = method_route(w, node, class, &action, (&method, &full));
        route.login = login
            .or_else(|| login_of(vm, &own, &action.scope, true))
            .or_else(|| login_of(vm, &class_annos, &action.scope, true));
        if quarkus {
            // What the extensions answer before the method runs.
            let mut early = Vec::new();
            if reading.bodies.iter().any(|b| !form(&b.mime)) {
                early.push(400);
            }
            if matches!(route.login, Some(Login::Need(_))) {
                early.extend([401, 403]);
            }
            for status in early {
                add_reply(&mut reading.replies, empty(status));
            }
        }
        if waits && reading.replies.is_empty() {
            reading
                .replies
                .push(crate::langs::oo::handler::untold(Some(200)));
        }
        if let Some(mime) = produces.first() {
            for r in &mut reading.replies {
                let good = r.status.is_none_or(|s| (200..300).contains(&s));
                if good && (r.schema.is_some() || r.unknown) {
                    r.mime = Some(mime.clone());
                }
            }
        }
        route.reading = reading;
        for filter in name_bound(vm, &own, &class_annos, &action.scope) {
            let guard = filter_guard(w, vm, &filter);
            route.guards.extend(guard);
        }
        docs::state(w, vm, &action.scope, (&own, &class_annos), &mut route);
        w.route(node, route);
    }
}

/// Whether a method returns a parameter that the request may leave out: without
/// it there is nothing to send.
fn gives_back(action: &Action) -> bool {
    let func = &action.func;
    let Some([.., Stmt::Expr(last)]) = func.body.as_deref() else {
        return false;
    };
    let name = match &*last.ex {
        Ex::Ret(Some(e)) => &e.ex,
        _ => &last.ex,
    };
    let Ex::Name(name) = &**name else {
        return false;
    };
    let Some(param) = action.told.params.iter().find(|p| p.name == *name) else {
        return false;
    };
    let read = |a: &Anno| place_of(&a.name).is_some_and(|p| p != Some(Place::Path));
    let may_be_null = param
        .ty
        .as_ref()
        .is_some_and(|t| match action.scope.unit.tongue {
            Tongue::Kotlin => t.nullable,
            _ => t.simple().starts_with(char::is_uppercase),
        });
    may_be_null
        && param.annos.iter().any(read)
        && !has_anno(
            &param.annos,
            &["DefaultValue", "NotNull", "NotBlank", "NotEmpty"],
        )
}

/// A method without a verb gives the object that answers below its path.
fn locate(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    below: &Below,
    class: &Rc<Class>,
    action: &Action,
    path: &str,
) {
    if below.depth > 5 {
        let reason = "The objects below this path hand on to each other without an end.";
        w.need(
            &action.told.file,
            action.told.line,
            &action.func.name,
            reason,
        );
        return;
    }
    let mut given = below.given.copy();
    for g in action.params(vm) {
        parameter(w, vm, &mut given, &g, (path, &[]));
    }
    let returns = unwrap(&action.returns(vm));
    let mut ty = match returns.simple() {
        "Class" => returns.arg(0).cloned().unwrap_or_default(),
        _ => returns,
    };
    if vm.prog.class(&ty.name).is_none_or(|c| c.is_abstract()) && action.func.body.is_some() {
        // Declared as `Object` or an interface: see what is really returned.
        let on = Val::Obj(vm.injected(class, Type::plain(&class.fq)));
        let (_, val) = w.handle_method(vm, &action.func, on, Vec::new());
        match val.each().first() {
            Some(Val::Obj(o)) => ty = o.ty.clone(),
            Some(Val::Type(t)) => ty = t.clone(),
            _ => {}
        }
    }
    let mut found = vm.prog.class(&ty.name).cloned();
    if let Some(c) = found.as_ref().filter(|c| c.is_abstract()) {
        let below = vm.prog.subclasses(&c.fq);
        if let [only] = below.as_slice() {
            found = Some(Rc::clone(only));
        }
    }
    match found {
        Some(class) => {
            let place = Below {
                node: below.node,
                depth: below.depth + 1,
                given,
            };
            resource(w, vm, &place, &class, path);
        }
        None => {
            let reason = "The object that answers below this path was not found.";
            w.need(
                &action.told.file,
                action.told.line,
                &action.func.name,
                reason,
            );
        }
    }
}

fn media(vm: &Vm<'_>, name: &str, own: &[Anno], class: &[Anno], scope: &Scope) -> Vec<String> {
    let a = anno(own, name).or_else(|| anno(class, name));
    let mut out: Vec<String> = a.map(|a| mimes(vm, a.value(), scope)).unwrap_or_default();
    out.retain(|m| m != "*/*");
    out
}

/// Parameters held by the resource object itself.
fn fields(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, class: &Rc<Class>, path: &str) {
    for (at, ty) in vm.prog.lineage(&Type::plain(&class.fq)) {
        let Some(scope) = vm.prog.scope_of(&at) else {
            continue;
        };
        let bound = Program::bind(&at, &ty);
        let given = at
            .fields
            .iter()
            .map(|f| (&f.name, &f.ty, &f.annos, f.optional));
        let made = at
            .ctors
            .iter()
            .flat_map(|c| c.params.iter())
            .map(|p| (&p.name, &p.ty, &p.annos, p.default.is_some()));
        for (name, ty, annos, has_default) in given.chain(made) {
            if !annos
                .iter()
                .any(|a| place_of(&a.name).is_some() || a.name == "BeanParam")
            {
                continue;
            }
            let g = Given {
                name: name.clone(),
                ty: ty
                    .as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default(),
                annos: annos.clone(),
                has_default,
            };
            parameter(w, vm, reading, &g, (path, &[]));
        }
    }
}

/// Where an annotated parameter comes from; `None` for the form.
fn place_of(name: &str) -> Option<Option<Place>> {
    Some(match name {
        "PathParam" | "RestPath" => Some(Place::Path),
        "QueryParam" | "RestQuery" => Some(Place::Query),
        "HeaderParam" | "RestHeader" => Some(Place::Header),
        "CookieParam" | "RestCookie" => Some(Place::Cookie),
        "FormParam" | "FormDataParam" | "RestForm" | "PartType" => None,
        _ => return None,
    })
}

fn parameter(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    g: &Given,
    (path, consumes): (&str, &[String]),
) {
    if docs::is_hidden(&g.annos) {
        return;
    }
    let must = has_anno(&g.annos, &["NotNull", "NotBlank", "NotEmpty"]);
    for a in &g.annos {
        let Some(place) = place_of(&a.name).filter(|_| a.name != "PartType") else {
            continue;
        };
        let stated = a.value().and_then(Expr::as_str).filter(|n| !n.is_empty());
        let name = stated.unwrap_or_else(|| match a.name.as_str() {
            // `@RestHeader String userAgent` reads `User-Agent`.
            "RestHeader" => header_case(&g.name),
            _ => g.name.clone(),
        });
        match place {
            Some(place) => add_param(w, reading, place, &name, g, must),
            None => {
                let multipart = a.name == "FormDataParam"
                    || is_file(&g.ty)
                    || consumes.iter().any(|m| m == MULTIPART);
                // What is told about a file beside its content.
                let file = matches!(
                    g.ty.simple(),
                    "FormDataContentDisposition" | "FormDataBodyPart" | "EntityPart"
                );
                let schema = if file {
                    serde_json::json!({"type": "string", "format": "binary"})
                } else {
                    param_schema(w, g)
                };
                reading.form_field(&name, schema, must);
                if multipart {
                    if let Some(b) = reading.bodies.iter_mut().find(|b| b.mime == FORM) {
                        b.mime = MULTIPART.to_owned();
                    }
                }
            }
        }
        return;
    }
    if has_anno(&g.annos, &["BeanParam", "MultipartForm"]) {
        bean(w, vm, reading, &g.ty, (path, consumes));
        return;
    }
    let skipped = [
        "Context",
        "Suspended",
        "MatrixParam",
        "RestMatrix",
        "Inject",
        "UnwrapException",
    ];
    if has_anno(&g.annos, &skipped) || GIVEN.contains(&g.ty.simple()) {
        return;
    }
    // Quarkus takes a path parameter by its name alone.
    let names = crate::langs::oo::common::path_names(path);
    if names.contains(&g.name) {
        add_param(w, reading, Place::Path, &g.name, g, true);
        return;
    }
    // Quarkus also binds a class whose fields are annotated without `@BeanParam`.
    let annotated = vm.prog.lineage(&g.ty).iter().any(|(c, _)| {
        c.fields
            .iter()
            .any(|f| f.annos.iter().any(|a| place_of(&a.name).is_some()))
    });
    if annotated {
        bean(w, vm, reading, &g.ty, (path, consumes));
        return;
    }
    let ty = unwrap(&g.ty);
    if ty.name.is_empty()
        || matches!(
            ty.simple(),
            "Form" | "MultivaluedMap" | "MultipartFormDataInput" | "FormDataMultiPart"
        )
    {
        let form = matches!(ty.simple(), "Form" | "MultivaluedMap");
        if ty.name.is_empty() {
            reading.body_unknown = true;
        } else {
            let mime = if form { FORM } else { MULTIPART };
            reading.body(mime, serde_json::json!({"type": "object"}), true);
        }
        return;
    }
    let consumes: Vec<String> = match (consumes.is_empty(), ty.simple()) {
        (true, "InputStream" | "File") => vec![BINARY.to_owned()],
        (true, "String") => vec![TEXT.to_owned()],
        _ => consumes.to_vec(),
    };
    add_body(w, reading, &ty, &consumes, !g.is_optional());
}

/// The annotated members of a parameter object.
fn bean(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    ty: &Type,
    (path, consumes): (&str, &[String]),
) {
    for (class, at) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let Some(_inside) = Inside::enter(&class) else {
            continue;
        };
        let bound = Program::bind(&class, &at);
        let fields = class.fields.iter().map(|f| (&f.name, &f.ty, &f.annos));
        let params = class
            .ctors
            .iter()
            .flat_map(|c| c.params.iter())
            .map(|p| (&p.name, &p.ty, &p.annos));
        for (name, ty, annos) in fields.chain(params) {
            if !annos
                .iter()
                .any(|a| place_of(&a.name).is_some() || a.name == "BeanParam")
            {
                continue;
            }
            let g = Given {
                name: name.clone(),
                ty: ty
                    .as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default(),
                annos: annos.clone(),
                has_default: false,
            };
            parameter(w, vm, reading, &g, (path, consumes));
        }
    }
}

// ---- filters, errors and logins ----

/// Exception mappers, in all their forms.
fn providers(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) {
    if let Some(ty) = vm
        .prog
        .ancestor(class, &["ExceptionMapper"])
        .and_then(|t| t.arg(0).cloned())
        .filter(|_| !class.is_abstract())
    {
        let on = Type::plain(&class.fq);
        if let Some((func, _)) = vm.prog.find_method(&on, "toResponse", 1) {
            let this = Val::Obj(vm.injected(class, on));
            let args = vec![(None, Val::Typed(ty.clone()))];
            let (mut reading, val) = w.handle_method(vm, &func, this, args);
            for reply in answers(&w.schemas, vm, &val, STYLE) {
                reading.answer(reply);
            }
            w.catcher(&ty.name, reading.replies);
        }
    }
    let within = if has_anno(&class.annos, &["Path"]) {
        class.fq.clone()
    } else {
        String::new()
    };
    for action in actions(vm, class, &|a| has_anno(a, &["ServerExceptionMapper"])) {
        let own = action.annos(vm);
        let mut types = anno(&own, "ServerExceptionMapper")
            .map(|a| class_args(vm, a.value(), &action.scope))
            .unwrap_or_default();
        if types.is_empty() {
            types.extend(action.params(vm).into_iter().map(|g| g.ty).take(1));
        }
        let (reading, _) = run(w, vm, class, &action, Reading::new(), STYLE);
        for ty in types {
            w.catcher_in(&within, &ty.name, reading.replies.clone());
        }
    }
}

/// Filters that apply to every resource.
fn bound_filters(w: &mut Web<'_>, vm: &Vm<'_>, node: usize) {
    for class in vm.prog.all_classes() {
        if class.is_abstract() || class.fq.contains('#') {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        if vm
            .prog
            .ancestor(&class, &["ContainerRequestFilter"])
            .is_some()
        {
            if bindings(vm, &class.annos, &scope).is_empty() {
                let guard = filter_guard(w, vm, &class);
                if let Some(guard) = guard {
                    w.guard(node, guard);
                }
            }
            continue;
        }
        for action in actions(vm, &class, &|a| has_anno(a, &["ServerRequestFilter"])) {
            let silent = Style {
                nothing: None,
                ..STYLE
            };
            let (mut reading, _) = run(w, vm, &class, &action, Reading::new(), silent);
            reading
                .replies
                .retain(|r| r.status.is_some_and(|s| s >= 300));
            let guard = Guard::read(reading, None);
            if guard.matters() {
                w.guard(node, guard);
            }
        }
    }
}

/// The annotations of a filter that are themselves marked as `@NameBinding`.
fn bindings(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Vec<String> {
    annos
        .iter()
        .filter(|a| {
            vm.prog
                .find_class(&a.name, scope)
                .is_some_and(|c| has_anno(&c.annos, &["NameBinding"]))
        })
        .map(|a| a.name.clone())
        .collect()
}

fn name_bound(vm: &Vm<'_>, own: &[Anno], class: &[Anno], scope: &Scope) -> Vec<Rc<Class>> {
    let mut wanted = bindings(vm, own, scope);
    wanted.extend(bindings(vm, class, scope));
    if wanted.is_empty() {
        return Vec::new();
    }
    vm.prog
        .all_classes()
        .into_iter()
        .filter(|c| {
            vm.prog.ancestor(c, &["ContainerRequestFilter"]).is_some()
                && c.annos.iter().any(|a| wanted.contains(&a.name))
        })
        .collect()
}

fn filter_guard(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> Option<Guard> {
    let on = Type::plain(&class.fq);
    let (func, _) = vm.prog.find_method(&on, "filter", 1)?;
    let ty = Type::plain("ContainerRequestContext");
    let args = vec![(None, vm.instance(w, &ty))];
    let this = Val::Obj(vm.injected(class, on));
    let (reading, _) = w.handle_method(vm, &func, this, args);
    let guard = Guard::read(reading, None);
    guard.matters().then_some(guard)
}

/// The kinds of login the application is set up with.
fn logins(w: &mut Web<'_>, vm: &Vm<'_>, name: &str, builds: &Builds) {
    let mut found = Vec::new();
    let config = &vm.prog.config;
    match name {
        "quarkus" => {
            let on = |k: &str| {
                config
                    .below(k)
                    .iter()
                    .any(|(_, rest, v)| rest.is_empty() && v == "true")
            };
            let tokens = [
                "quarkus-smallrye-jwt",
                "quarkus-oidc",
                "quarkus-elytron-security-oauth2",
            ];
            if tokens.iter().any(|t| builds.any(t)) || !config.below("quarkus.oidc.").is_empty() {
                found.push(Scheme::Bearer);
            }
            if on("quarkus.http.auth.basic") {
                found.push(Scheme::Basic);
            }
            if on("quarkus.http.auth.form.enabled") {
                found.push(Scheme::Cookie("quarkus-credential".to_owned()));
            }
        }
        _ => {
            for (class, scheme) in [
                ("BasicCredentialAuthFilter", Scheme::Basic),
                ("OAuthCredentialAuthFilter", Scheme::Bearer),
                ("JwtAuthFilter", Scheme::Bearer),
            ] {
                if mentions(vm, class) {
                    found.push(scheme);
                }
            }
            if has_login_config(vm) {
                found.push(Scheme::Bearer);
            }
        }
    }
    for scheme in found {
        if !w.schemes.contains(&scheme) {
            w.schemes.push(scheme);
        }
    }
}

/// MicroProfile JWT: `@LoginConfig(authMethod = "MP-JWT")`.
fn has_login_config(vm: &Vm<'_>) -> bool {
    vm.prog.annotated(&["LoginConfig"]).iter().any(|c| {
        anno(&c.annos, "LoginConfig")
            .and_then(|a| a.get("authMethod"))
            .and_then(Expr::as_str)
            .is_some_and(|m| m == "MP-JWT")
    })
}

/// Whether a library class is made or named anywhere in the program.
fn mentions(vm: &Vm<'_>, name: &str) -> bool {
    vm.prog.units.iter().any(|u| {
        u.imports
            .iter()
            .any(|i| i.path.split('.').any(|p| p == name))
    })
}

/// `quarkus.http.auth.permission.NAME.paths=/admin/*` and its policy.
fn permissions(w: &mut Web<'_>, vm: &Vm<'_>, name: &str) {
    if name != "quarkus" {
        return;
    }
    let root = vm
        .prog
        .config
        .below("quarkus.http.root-path")
        .into_iter()
        .map(|(_, _, v)| v.trim_end_matches('/').to_owned())
        .find(|v| v.len() > 1);
    let mut names: Vec<(String, Vec<String>, Vec<String>, String)> = Vec::new();
    for (_, key, value) in vm.prog.config.below("quarkus.http.auth.permission.") {
        let Some((set, field)) = key.rsplit_once('.') else {
            continue;
        };
        let set = set.trim_matches('"');
        if !names.iter().any(|n| n.0 == set) {
            names.push((set.to_owned(), Vec::new(), Vec::new(), String::new()));
        }
        let Some(entry) = names.iter_mut().find(|n| n.0 == set) else {
            continue;
        };
        let list = || value.split(',').map(|v| v.trim().to_owned());
        match field.split('[').next().unwrap_or(field) {
            // They are written below the root path, rules are matched without it.
            "paths" => entry.1.extend(list().map(|p| {
                let bare = root
                    .as_deref()
                    .and_then(|r| p.strip_prefix(r))
                    .unwrap_or(&p);
                deep(&join("", bare))
            })),
            "methods" => entry.2.extend(list().map(|m| m.to_uppercase())),
            "policy" => entry.3 = value,
            _ => {}
        }
    }
    let mut rules: Vec<Rule> = names
        .into_iter()
        .filter(|(_, paths, _, _)| !paths.is_empty())
        .map(|(_, paths, methods, policy)| Rule {
            list: usize::MAX,
            methods,
            paths,
            within: Vec::new(),
            login: if policy == "permit" {
                Login::Open
            } else {
                Login::Need(Vec::new())
            },
        })
        .collect();
    // The longest path decides.
    rules.sort_by_key(|r| {
        let longest = r
            .paths
            .iter()
            .map(|p| p.trim_end_matches('*').len())
            .max()
            .unwrap_or(0);
        std::cmp::Reverse(longest)
    });
    w.rules.extend(rules);
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn resources_locators_and_mappers() {
        let api = java(&[(
            "src/main/java/a/Shop.java",
            r#"
package a;
import jakarta.ws.rs.*;
import jakarta.ws.rs.core.*;
import jakarta.ws.rs.ext.*;
import java.util.List;

@ApplicationPath("/api")
class App extends Application {}

record Lamp(long id, String name) {}

@Path("/lamps")
@Produces(MediaType.APPLICATION_JSON)
@Consumes(MediaType.APPLICATION_JSON)
public class Lamps {
    @GET
    public List<Lamp> all(@QueryParam("page") @DefaultValue("1") int page) { return List.of(); }

    @GET @Path("{id: \\d+}")
    public Lamp one(@PathParam("id") long id) {
        if (id == 0) throw new NotFoundException();
        return new Lamp(id, "x");
    }

    @POST
    public Response add(Lamp lamp, @Context UriInfo uri) {
        return Response.created(uri.getAbsolutePath()).entity(lamp).build();
    }

    @DELETE @Path("{id}")
    public void drop(@PathParam("id") long id) {}

    @Path("{id}/bulbs")
    public Bulbs bulbs(@PathParam("id") long id) { return new Bulbs(); }
}

class Bulbs {
    @GET @Path("/{n}")
    @Produces("text/plain")
    public String one(@PathParam("n") int n, @HeaderParam("X-Watt") Integer watt) { return "x"; }
}

@Provider
class Missing implements ExceptionMapper<NotFoundException> {
    record Fault(String text) {}
    public Response toResponse(NotFoundException e) {
        return Response.status(404).entity(new Fault("no")).build();
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /api/lamps/{id}",
                "GET /api/lamps",
                "GET /api/lamps/{id}",
                "GET /api/lamps/{id}/bulbs/{n}",
                "POST /api/lamps",
            ]
        );
        assert_eq!(
            statuses(api.op("GET /api/lamps/{id}")),
            ["200 application/json Lamp", "404 application/json Fault"]
        );
        let add = api.op("POST /api/lamps");
        assert_eq!(body(add), "application/json Lamp!");
        assert_eq!(statuses(add), ["201 application/json Lamp"]);
        assert_eq!(statuses(api.op("DELETE /api/lamps/{id}")), ["204"]);
        let bulb = api.op("GET /api/lamps/{id}/bulbs/{n}");
        assert_eq!(statuses(bulb), ["200 text/plain string"]);
        assert_eq!(params(api.op("GET /api/lamps")), ["query page integer"]);
    }

    #[test]
    fn quarkus_annotations_and_settings() {
        let api = java(&[
            (
                "src/main/kotlin/a/Rooms.kt",
                r#"
package a

import io.quarkus.security.Authenticated
import io.smallrye.mutiny.Uni
import jakarta.annotation.security.PermitAll
import jakarta.ws.rs.*
import org.jboss.resteasy.reactive.*

data class Room(val id: Long, val name: String)

@Path("/rooms")
@Authenticated
class Rooms {
    @GET
    @Path("/{id}")
    fun one(id: Long, @RestQuery full: Boolean?): Uni<Room> = Uni.createFrom().item(Room(id, "x"))

    @POST
    @ResponseStatus(201)
    fun add(room: Room): Room = room

    @GET
    @PermitAll
    @Path("/count")
    fun count(@RestHeader userAgent: String?): RestResponse<Long> = RestResponse.ok(1L)
}
"#,
            ),
            (
                "src/main/resources/application.properties",
                "quarkus.http.root-path=/q\nquarkus.rest.path=/v1\nquarkus.http.auth.basic=true\n",
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /q/v1/rooms/count",
                "GET /q/v1/rooms/{id}",
                "POST /q/v1/rooms"
            ]
        );
        let one = api.op("GET /q/v1/rooms/{id}");
        assert_eq!(params(one), ["path id integer!", "query full boolean"]);
        assert_eq!(auth(one), "basic");
        assert_eq!(statuses(one), ["200 application/json Room", "401", "403"]);
        assert_eq!(
            statuses(api.op("POST /q/v1/rooms")),
            ["201 application/json Room", "400", "401", "403"]
        );
        let count = api.op("GET /q/v1/rooms/count");
        assert_eq!(auth(count), "none");
        assert_eq!(params(count), ["header User-Agent string"]);
    }
}
