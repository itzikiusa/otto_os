//! Spring MVC and WebFlux controllers with annotations.

use std::rc::Rc;

use serde_json::json;

use super::docs;
use super::Builds;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::Style;
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{add_reply, empty, Reading, FORM, HTML, MULTIPART, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::routes::{join, text, Dialect, Kept, Login, Origin, Web};
use crate::langs::oo::schema::{is_file, is_simple, unwrap};
use crate::langs::oo::status::status_of;
use crate::model::{Place, Scheme};

const NAME: &str = "spring";
/// `PathMatchConfigurer`.
const PATHS: &str = "spring.paths";
/// A controller class handed to the predicate of a path prefix.
const CLASS: &str = "spring.class";
const VIEWS: &str = "spring.views";
/// `ResourceHandlerRegistry`.
const FILES: &str = "spring.files";
/// `ApiVersionConfigurer`: how a request says which version it wants.
const VERSION: &str = "spring.version";

const MAPPINGS: &[(&str, &str)] = &[
    ("GetMapping", "GET"),
    ("PostMapping", "POST"),
    ("PutMapping", "PUT"),
    ("DeleteMapping", "DELETE"),
    ("PatchMapping", "PATCH"),
    ("RequestMapping", ""),
    ("GetExchange", "GET"),
    ("PostExchange", "POST"),
    ("PutExchange", "PUT"),
    ("DeleteExchange", "DELETE"),
    ("PatchExchange", "PATCH"),
    ("HttpExchange", ""),
];

/// Parameters the framework fills in with something that is not in the request.
const GIVEN: &[&str] = &[
    "HttpServletRequest",
    "HttpServletResponse",
    "ServletRequest",
    "ServletResponse",
    "HttpSession",
    "WebRequest",
    "NativeWebRequest",
    "ServerWebExchange",
    "ServerHttpRequest",
    "ServerHttpResponse",
    "WebSession",
    "Principal",
    "Authentication",
    "Locale",
    "TimeZone",
    "ZoneId",
    "BindingResult",
    "Errors",
    "Model",
    "ModelMap",
    "ModelAndView",
    "Map",
    "UriComponentsBuilder",
    "ServletUriComponentsBuilder",
    "UriBuilder",
    "HttpMethod",
    "SessionStatus",
    "RedirectAttributes",
    "Continuation",
    "OutputStream",
    "Writer",
    "PushBuilder",
    "HttpHeaders",
    "Rendering",
    "JwtAuthenticationToken",
    "OAuth2AuthenticationToken",
    "MultipartHttpServletRequest",
    "CsrfToken",
    "Device",
    "HandlerMethod",
    "SecurityContext",
    "UserDetails",
];

/// Path settings of Spring Boot.
pub(crate) fn base(prog: &Program, file: &str) -> Option<String> {
    let first = prog.config.first(
        file,
        &[
            "server.servlet.context-path",
            "server.servlet.contextPath",
            "server.context-path",
            "spring.webflux.base-path",
        ],
    );
    let servlet = prog
        .config
        .get(file, "spring.mvc.servlet.path")
        .map(|p| p.trim_end_matches("/*").to_owned());
    match (first, servlet) {
        (None, None) => None,
        (a, b) => Some(join(&a.unwrap_or_default(), &b.unwrap_or_default())),
    }
}

/// Collects what configuration classes add: prefixes and plain view routes.
pub(crate) struct Setup;

impl Dialect for Setup {
    fn packages(&self) -> &[&str] {
        &["org.springframework.web", "org.springframework.boot"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "addPathPrefix",
            "addViewController",
            "addRedirectViewController",
            "addStatusController",
            "registerMapping",
            "setPathPrefixes",
            "addResourceHandler",
            "useRequestHeader",
            "useQueryParam",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        match ty.simple() {
            "PathMatchConfigurer" => Some(Val::Host(PATHS, 0)),
            "ViewControllerRegistry" => Some(Val::Host(VIEWS, w.node(NAME, Origin::Made))),
            "ResourceHandlerRegistry" => Some(Val::Host(FILES, w.node(NAME, Origin::Made))),
            "ApiVersionConfigurer" => Some(Val::Host(VERSION, 0)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if c.name == "registerMapping" && c.args.len() == 3 {
            return by_hand(w, vm, frame, c);
        }
        let (kind, id) = target(frame, c)?;
        match kind {
            PATHS => {
                if c.name == "addPathPrefix" {
                    if let Some(prefix) = path_arg(w, frame, c, c.arg(0)) {
                        w.keep(Kept {
                            text: Some(prefix),
                            vals: vec![
                                Val::Host(PATHS, 0),
                                c.arg(1).cloned().unwrap_or(Val::Unknown),
                            ],
                            ..Kept::default()
                        });
                    }
                }
                Some(Val::Host(PATHS, 0))
            }
            VIEWS => {
                let status = match c.name {
                    "addViewController" => 200,
                    "addRedirectViewController" => 302,
                    "addStatusController" => c.arg(1).and_then(status_of)?,
                    _ => return Some(Val::Host(VIEWS, id)),
                };
                let path = path_arg(w, frame, c, c.arg(0))?;
                let mut reading = Reading::new();
                if status == 200 {
                    reading.send(200, HTML, text());
                } else {
                    reading.status(Some(status));
                    reading.send_nothing(status);
                }
                let spot = Spot {
                    frame,
                    node: id,
                    line: c.line,
                };
                register(w, spot, ("GET", &path), &Val::Unknown, reading, None);
                Some(Val::Host(VIEWS, id))
            }
            FILES if c.name == "addResourceHandler" => {
                let spot = Spot {
                    frame,
                    node: id,
                    line: c.line,
                };
                let patterns = c.args.iter().flat_map(|(_, v)| v.items());
                for pattern in patterns.filter_map(|v| v.as_str().map(str::to_owned)) {
                    if !pattern.trim_matches(['/', '*']).is_empty() {
                        files_like(w, spot, &pattern);
                    }
                }
                Some(Val::Unknown)
            }
            VERSION => {
                let kept = match c.name {
                    "useRequestHeader" | "useQueryParam" => Kept {
                        text: c.str(0).map(str::to_owned),
                        methods: vec![c.name.to_owned()],
                        vals: vec![Val::Host(VERSION, 0)],
                        ..Kept::default()
                    },
                    // Marks that a request may go without.
                    "setDefaultVersion" => Kept {
                        vals: vec![Val::Host(VERSION, 0)],
                        flag: true,
                        ..Kept::default()
                    },
                    "setVersionRequired" => Kept {
                        vals: vec![Val::Host(VERSION, 0)],
                        flag: matches!(c.arg(0), Some(Val::Bool(false))),
                        ..Kept::default()
                    },
                    _ => return Some(Val::Host(VERSION, id)),
                };
                w.keep(kept);
                Some(Val::Host(VERSION, id))
            }
            CLASS => {
                let class = match &w.kept[id].vals[0] {
                    Val::Obj(o) => Rc::clone(&o.class),
                    _ => return None,
                };
                match c.name {
                    "isAnnotationPresent" | "getAnnotation" | "hasAnnotation" => {
                        let ty = c.given_type()?;
                        let scope = vm.prog.scope_of(&class)?;
                        let all = expand(vm, &class.annos, &scope);
                        Some(Val::Bool(has_anno(&all, &[ty.simple()])))
                    }
                    "getPackageName" | "getPackage" => Some(Val::str(&class.pkg)),
                    "getName" => Some(Val::str(&class.fq)),
                    "getSimpleName" => Some(Val::str(&class.name)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        let Val::Host(CLASS, id) = recv else {
            return None;
        };
        let Val::Obj(o) = &w.kept[*id].vals[0] else {
            return None;
        };
        match name {
            "packageName" => Some(Val::str(&o.class.pkg)),
            "simpleName" => Some(Val::str(&o.class.name)),
            _ => None,
        }
    }
}

/// `mapping.registerMapping(RequestMappingInfo.paths("/x").methods(GET).build(), handler, method)`
fn by_hand(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    let mut paths = Vec::new();
    let mut methods = Vec::new();
    let mut at = c.arg(0).cloned();
    while let Some(Val::Sym(s)) = at {
        let given = s.args.iter().flat_map(|(_, v)| v.items());
        match s.name.as_str() {
            "paths" => paths.extend(given.filter_map(|v| v.as_str().map(str::to_owned))),
            "methods" => methods.extend(given.filter_map(|v| method_of(&v))),
            _ => {}
        }
        at = s.recv.clone();
    }
    let func = match c.arg(2) {
        Some(Val::Sym(s)) if s.name.ends_with("Method") => {
            let name = s.args.iter().find_map(|(_, v)| v.as_str());
            let ty = c.arg(1).and_then(|v| vm.type_of(v));
            name.zip(ty)
                .and_then(|(n, t)| vm.prog.find_method(&t, n, 0))
                .map(|(f, _)| f)
        }
        _ => None,
    };
    if paths.is_empty() {
        let file = frame.file();
        w.need(
            &file,
            c.line,
            "registerMapping(...)",
            "The path of this route is worked out at run time.",
        );
        return Some(Val::Null);
    }
    if methods.is_empty() {
        methods.push("ANY".to_owned());
    }
    let node = w.node(NAME, Origin::Made);
    let handler = match (&func, c.arg(1)) {
        (Some(f), Some(on)) => vm.method_value(on, f),
        _ => Val::Unknown,
    };
    for path in &paths {
        for method in &methods {
            let (mut reading, val) = w.handle(vm, &handler, None, Vec::new());
            for reply in crate::langs::oo::answers::answers(&w.schemas, vm, &val, style(200, TEXT))
            {
                reading.answer(reply);
            }
            let spot = Spot {
                frame,
                node,
                line: c.line,
            };
            register(w, spot, (method, path), &handler, reading, None);
        }
    }
    Some(Val::Null)
}

fn style(status: i64, text: &'static str) -> Style {
    Style {
        status,
        text,
        nothing: Some(status),
        absent: None,
    }
}

fn mapping(annos: &[Anno]) -> Option<(&Anno, &'static str)> {
    annos.iter().find_map(|a| {
        MAPPINGS
            .iter()
            .find(|(n, _)| *n == a.name)
            .map(|(_, m)| (a, *m))
    })
}

/// What a mapping annotation says.
#[derive(Default)]
struct Mapping {
    /// `None` when a path is worked out at run time.
    paths: Option<Vec<String>>,
    methods: Vec<String>,
    consumes: Vec<String>,
    produces: Vec<String>,
    /// Conditions such as `type=a` on the query and on headers.
    params: Vec<String>,
    headers: Vec<String>,
    /// The version of the API it is for.
    version: Option<String>,
}

fn read_mapping(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Option<Mapping> {
    let (a, method) = mapping(annos)?;
    let paths = texts(
        vm,
        a.first_of(&["path", "url"]).or_else(|| a.value()),
        scope,
    );
    let mut methods = words(vm, a.get("method"), scope);
    methods.retain(|m| !m.is_empty());
    if !method.is_empty() {
        methods = vec![method.to_owned()];
    }
    Some(Mapping {
        paths: paths
            .ok()
            .map(|p| if p.is_empty() { vec![String::new()] } else { p }),
        methods,
        consumes: mimes(vm, a.first_of(&["consumes", "contentType"]), scope),
        produces: mimes(vm, a.first_of(&["produces", "accept"]), scope),
        params: texts(vm, a.get("params"), scope).unwrap_or_default(),
        headers: texts(vm, a.get("headers"), scope).unwrap_or_default(),
        version: a.get("version").and_then(|e| vm.text(e, scope)),
    })
}

/// Read every controller.
pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    if !vm.prog.uses(&["org.springframework"]) {
        return;
    }
    docs::schemes(w, vm);
    let mut controllers = Vec::new();
    for class in vm.prog.all_classes() {
        if class.is_abstract() || class.fq.contains('#') || class.kind == Kind::Annotation {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let annos = expand(vm, &class.annos, &scope);
        if has_anno(&annos, &["RestControllerAdvice", "ControllerAdvice"]) {
            catchers(w, vm, &class, "");
        } else if has_anno(&annos, &["RestController", "Controller"])
            && !class
                .annos
                .iter()
                .any(|a| a.name == "Controller" && scope.unit.imports_from("io.micronaut"))
        {
            controllers.push((class, scope, annos));
        }
    }
    let node = w.node(NAME, Origin::Made);
    let served = |key: &str| {
        let key = key.replace(['-', '_'], "").to_lowercase();
        key == "spring.mvc.staticpathpattern" || key == "spring.webflux.staticpathpattern"
    };
    for (file, line, pattern) in vm.prog.config.places(&served) {
        if !pattern.trim_matches(['/', '*']).is_empty() {
            files_set(w, node, (&file, line), &pattern);
        }
    }
    for (class, scope, annos) in &controllers {
        catchers(w, vm, class, &class.fq);
        let secured = builds.has(&class.file, "spring-boot-starter-security") && w.rules.is_empty();
        controller(w, vm, node, (class, scope, annos), secured);
    }
    if builds.any("spring-boot-starter-data-rest") {
        w.note(
            "Spring Data REST also publishes the repositories of this project; those operations are not listed.",
        );
    }
}

/// The paths in front of what a class serves for an interface that a build
/// generates. `None` when one is worked out at run time.
pub(super) fn fronts(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    class: &Rc<Class>,
    scope: &Scope,
) -> Option<Vec<String>> {
    let annos = expand(vm, &class.annos, scope);
    let own = match read_mapping(vm, &annos, scope) {
        Some(mapping) => mapping.paths?,
        None => vec![String::new()],
    };
    let prefix = prefixes(w, vm, class, &annos);
    Some(own.iter().map(|path| join(&prefix, path)).collect())
}

/// How a request names the version of the API: in the query or in a header, and
/// whether it has to. Set up in code or in the settings.
fn versions(w: &Web<'_>, vm: &Vm<'_>, file: &str) -> Vec<(Place, String, bool)> {
    let config = &vm.prog.config;
    let set = |key: &str| {
        let keys = [
            format!("spring.mvc.apiversion.{key}"),
            format!("spring.webflux.apiversion.{key}"),
        ];
        config.first(file, &[&keys[0], &keys[1]])
    };
    let mut ways = Vec::new();
    let mut free = set("default").is_some() || set("required").is_some_and(|v| v == "false");
    for k in &w.kept {
        if !matches!(k.vals.first(), Some(Val::Host(VERSION, _))) {
            continue;
        }
        free |= k.flag;
        if let (Some(name), Some(way)) = (&k.text, k.methods.first()) {
            let place = match way.as_str() {
                "useQueryParam" => Place::Query,
                _ => Place::Header,
            };
            ways.push((place, name.clone()));
        }
    }
    ways.extend(set("use.header").map(|n| (Place::Header, n)));
    ways.extend(set("use.query-parameter").map(|n| (Place::Query, n)));
    let must = !free && ways.len() == 1;
    ways.into_iter().map(|(p, n)| (p, n, must)).collect()
}

/// The path prefixes configuration adds to a controller.
fn prefixes(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>, annos: &[Anno]) -> String {
    let set: Vec<(String, Val)> = w
        .kept
        .iter()
        .filter(|k| matches!(k.vals.first(), Some(Val::Host(PATHS, _))))
        .filter_map(|k| Some((k.text.clone()?, k.vals.get(1)?.clone())))
        .collect();
    for (prefix, fits) in set {
        let yes = match &fits {
            Val::Fn(_) => {
                let on = Val::Obj(vm.injected(class, Type::plain(&class.fq)));
                let k = w.keep(Kept {
                    vals: vec![on],
                    ..Kept::default()
                });
                matches!(
                    vm.invoke(w, &fits, vec![(None, Val::Host(CLASS, k))]),
                    Val::Bool(true)
                )
            }
            Val::Sym(_) => {
                let mut at = Some(fits.clone());
                let mut yes = false;
                while let Some(Val::Sym(s)) = at {
                    for (_, v) in &s.args {
                        yes |= match v {
                            Val::Type(t) if s.name.contains("nnotation") => {
                                has_anno(annos, &[t.simple()])
                            }
                            Val::Type(t) => vm.prog.class(&t.name).is_some_and(|c| {
                                s.name.contains("ackage") && class.pkg.starts_with(&c.pkg)
                                    || c.fq == class.fq
                            }),
                            Val::Str(p) => class.pkg.starts_with(p.as_str()),
                            _ => false,
                        };
                    }
                    at = s.recv.clone();
                }
                yes
            }
            _ => false,
        };
        if yes {
            return prefix;
        }
    }
    String::new()
}

fn controller(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    (class, scope, annos): (&Rc<Class>, &Scope, &[Anno]),
    secured: bool,
) {
    let mut top = None;
    let mut class_annos: Vec<Anno> = annos.to_vec();
    for (at, _) in vm.prog.lineage(&Type::plain(&class.fq)) {
        let Some(own) = vm.prog.scope_of(&at) else {
            continue;
        };
        let all = expand(vm, &at.annos, &own);
        if top.is_none() {
            top = read_mapping(vm, &all, &own);
        }
        if at.fq != class.fq {
            class_annos.extend(all);
        }
    }
    let top = top.unwrap_or(Mapping {
        paths: Some(vec![String::new()]),
        ..Mapping::default()
    });
    let prefix = prefixes(w, vm, class, annos);
    let body = has_anno(annos, &["RestController", "ResponseBody"]);
    let versions = versions(w, vm, &class.file);
    let local = w.local_replies(&class.fq);
    for action in actions(vm, class, &|a| mapping(a).is_some()) {
        let own = action.annos(vm);
        let Some(m) = read_mapping(vm, &own, &action.scope) else {
            continue;
        };
        let (Some(outer), Some(inner)) = (&top.paths, &m.paths) else {
            let reason = "The path of this route is worked out at run time.";
            w.need(
                &action.told.file,
                action.told.line,
                &action.func.name,
                reason,
            );
            continue;
        };
        let mut methods = top.methods.clone();
        methods.extend(
            m.methods
                .iter()
                .filter(|x| !top.methods.contains(x))
                .cloned(),
        );
        if methods.is_empty() {
            methods.push("ANY".to_owned());
        }
        let writes = body || has_anno(&own, &["ResponseBody"]);
        for method in &methods {
            let consumes = if m.consumes.is_empty() {
                &top.consumes
            } else {
                &m.consumes
            };
            let mut reading = Reading::new();
            let at = At {
                method,
                consumes,
                scope: &action.scope,
            };
            for g in action.params(vm) {
                parameter(w, vm, &mut reading, &g, &at);
            }
            conditions(
                &mut reading,
                top.params.iter().chain(&m.params),
                Place::Query,
            );
            conditions(
                &mut reading,
                top.headers.iter().chain(&m.headers),
                Place::Header,
            );
            if let Some(version) = m.version.as_ref().or(top.version.as_ref()) {
                for (place, name, must) in &versions {
                    let mut schema = text();
                    // `1.2+` also takes what comes after it.
                    if !version.ends_with('+') {
                        schema["enum"] = json!([version]);
                    }
                    reading.param(*place, name, schema, *must);
                }
            }
            let status = stated_status(vm, &own, &action.scope)
                .or_else(|| stated_status(vm, annos, scope))
                .unwrap_or(200);
            let kind = style(status, if writes { TEXT } else { HTML });
            let (mut reading, val) = run(w, vm, class, &action, reading, kind);
            let returns = action.returns(vm);
            if !writes {
                as_view(&mut reading, &returns, &val, status);
            }
            let produces = if m.produces.is_empty() {
                &top.produces
            } else {
                &m.produces
            };
            media(&mut reading, &returns, produces);
            // Handlers in the controller are there for its routes, also for what is
            // thrown further below.
            for reply in &local {
                add_reply(&mut reading.replies, reply.clone());
            }
            let login = login_of(vm, &own, &action.scope, false)
                .or_else(|| login_of(vm, &class_annos, scope, false))
                .or_else(|| secured.then(|| Login::Need(vec![Scheme::Basic])));
            for a in outer {
                for b in inner {
                    let path = join(&prefix, &join(a, b));
                    let mut route = method_route(w, node, class, &action, (method, &path));
                    route.reading = reading.copy();
                    route.login.clone_from(&login);
                    docs::state(w, vm, &action.scope, (&own, &class_annos), &mut route);
                    w.route(node, route);
                }
            }
        }
    }
}

fn stated_status(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Option<i64> {
    let a = anno(annos, "ResponseStatus")?;
    let e = a.first_of(&["code"]).or_else(|| a.value())?;
    status_of(&vm.constant(e, scope))
}

/// `params = "type=a"` needs the parameter with that value.
fn conditions<'a>(reading: &mut Reading, list: impl Iterator<Item = &'a String>, place: Place) {
    for rule in list {
        if rule.starts_with('!') || rule.contains("!=") {
            continue;
        }
        let (name, value) = match rule.split_once('=') {
            Some((n, v)) => (n, Some(v)),
            None => (rule.as_str(), None),
        };
        let special = ["content-type", "accept"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n));
        if special {
            continue;
        }
        let mut schema = text();
        if let Some(v) = value {
            schema["enum"] = json!([v]);
        }
        reading.param(place, name, schema, true);
    }
}

/// A controller without `@ResponseBody` returns the name of a page.
fn as_view(reading: &mut Reading, returns: &Type, val: &Val, status: i64) {
    let inner = unwrap(returns);
    let page = matches!(
        inner.simple(),
        "ModelAndView"
            | "View"
            | "Model"
            | "Rendering"
            | "Fragment"
            | "void"
            | "Void"
            | "Unit"
            | "Map"
    );
    if page {
        reading.replies.retain(|r| r.status != Some(status));
        reading.reply(Some(status), Some(HTML), Some(text()));
    }
    let vals = val.each();
    let moved = vals.iter().filter(|v| docs::is_redirect(v)).count();
    if moved > 0 {
        if moved == vals.len() {
            reading.replies.retain(|r| r.status != Some(status));
        }
        reading.replies.push(empty(302));
    }
}

/// Media types the mapping states, and streams of events.
fn media(reading: &mut Reading, returns: &Type, produces: &[String]) {
    fn holds(ty: &Type, name: &str) -> bool {
        ty.simple() == name || ty.args.iter().any(|a| holds(a, name))
    }
    let events = holds(returns, "SseEmitter") || holds(returns, "ServerSentEvent");
    let mime = if events {
        Some("text/event-stream")
    } else {
        produces.first().map(String::as_str)
    };
    let Some(mime) = mime else { return };
    for r in &mut reading.replies {
        let good = r.status.is_none_or(|s| (200..300).contains(&s));
        if good && (r.schema.is_some() || r.unknown) {
            r.mime = Some(mime.to_owned());
            if events {
                r.schema = Some(text());
                r.unknown = false;
            }
        }
    }
}

fn named(vm: &Vm<'_>, a: &Anno, g: &Given, scope: &Scope) -> String {
    a.first_of(&["name"])
        .or_else(|| a.value())
        .and_then(|e| vm.text(e, scope))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| g.name.clone())
}

/// The mapping a parameter belongs to.
struct At<'a> {
    method: &'a str,
    consumes: &'a [String],
    scope: &'a Scope,
}

fn parameter(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, g: &Given, at: &At<'_>) {
    if docs::is_hidden(&g.annos) {
        return;
    }
    let consumes = at.consumes;
    let form = consumes.iter().any(|m| m == FORM || m == MULTIPART);
    let needed = |a: &Anno| {
        let off = a
            .get("required")
            .is_some_and(|e| matches!(&*e.ex, Ex::Bool(false)));
        !off && a.get("defaultValue").is_none() && !g.is_optional()
    };
    let is_map = matches!(
        g.ty.simple(),
        "Map" | "MultiValueMap" | "HttpHeaders" | "MutableMap"
    );
    for a in &g.annos {
        let place = match a.name.as_str() {
            "PathVariable" => Place::Path,
            "RequestParam" => Place::Query,
            "RequestHeader" => Place::Header,
            "CookieValue" => Place::Cookie,
            "RequestBody" => {
                add_body(w, reading, &g.ty, consumes, needed(a));
                return;
            }
            "RequestPart" => {
                let name = named(vm, a, g, at.scope);
                part(w, reading, &name, g, needed(a));
                return;
            }
            "ModelAttribute" | "ParameterObject" | "BeanParam" => {
                bound(w, vm, reading, &g.ty, form);
                return;
            }
            "RequestAttribute"
            | "SessionAttribute"
            | "SessionAttributes"
            | "Value"
            | "AuthenticationPrincipal"
            | "CurrentSecurityContext"
            | "MatrixVariable"
            | "RegisteredOAuth2AuthorizedClient"
            | "CurrentUser" => return,
            _ => continue,
        };
        if is_map {
            return;
        }
        let name = named(vm, a, g, at.scope);
        // Beside files the plain values of a request are read from its query too.
        let field = consumes.iter().any(|m| m == FORM) || is_file(&g.ty);
        if place == Place::Query && field {
            part(w, reading, &name, g, needed(a));
        } else {
            add_param(w, reading, place, &name, g, needed(a));
        }
        return;
    }
    let inner = unwrap(&g.ty);
    match inner.simple() {
        "Pageable" | "PageRequest" => {
            for (name, ty) in [("page", "int"), ("size", "int")] {
                reading.param(Place::Query, name, w.schemas.of(&Type::plain(ty)), false);
            }
            reading.param(Place::Query, "sort", w.schemas.of(&list_of_text()), false);
        }
        "Sort" => reading.param(Place::Query, "sort", w.schemas.of(&list_of_text()), false),
        "HttpEntity" | "RequestEntity" => {
            if let Some(ty) = inner.arg(0) {
                add_body(w, reading, ty, consumes, true);
            }
        }
        "InputStream" | "Reader" => reading.body_unknown = true,
        name if GIVEN.contains(&name) => {}
        "" => {}
        _ if is_file(&inner) => part(w, reading, &g.name, g, false),
        _ if is_simple(vm.prog, &inner) => {
            add_param(w, reading, Place::Query, &g.name, g, false);
        }
        _ if vm.prog.class(&inner.name).is_some() => {
            bound(w, vm, reading, &inner, form && at.method != "GET");
        }
        _ => {}
    }
}

/// One part of a form.
fn part(w: &Web<'_>, reading: &mut Reading, name: &str, g: &Given, required: bool) {
    let schema = param_schema(w, g);
    let json = !is_simple(w.schemas.prog, &g.ty) && !is_file(&g.ty);
    reading.form_field(name, schema, required);
    if json {
        if let Some(b) = reading.bodies.iter_mut().find(|b| b.mime == FORM) {
            b.mime = MULTIPART.to_owned();
        }
    }
}

/// An object filled from the query or from a form.
fn bound(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, ty: &Type, form: bool) {
    let files = vm
        .prog
        .lineage(ty)
        .iter()
        .any(|(c, _)| c.fields.iter().any(|f| f.ty.as_ref().is_some_and(is_file)));
    let place = (!form && !files).then_some(Place::Query);
    object_params(w, vm, reading, ty, place);
}

/// `@ExceptionHandler` methods; `within` limits them to one controller.
fn catchers(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>, within: &str) {
    for action in actions(vm, class, &|a| has_anno(a, &["ExceptionHandler"])) {
        let own = action.annos(vm);
        let Some(a) = anno(&own, "ExceptionHandler") else {
            continue;
        };
        let mut types = class_args(
            vm,
            a.first_of(&["exception"]).or_else(|| a.value()),
            &action.scope,
        );
        if types.is_empty() {
            types = action
                .params(vm)
                .into_iter()
                .map(|g| g.ty)
                .filter(|t| t.simple().ends_with("Exception") || t.simple().ends_with("Throwable"))
                .collect();
        }
        let status = stated_status(vm, &own, &action.scope).unwrap_or(200);
        let (reading, _) = run(w, vm, class, &action, Reading::new(), style(status, TEXT));
        for ty in types {
            w.catcher_in(within, &ty.name, reading.replies.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn controllers_with_inherited_and_combined_paths() {
        let api = java(&[
            (
                "src/main/java/a/HiveController.java",
                r#"
package a;
import org.springframework.http.*;
import org.springframework.web.bind.annotation.*;
import java.util.List;

interface HiveApi {
    @GetMapping("/{id}")
    Hive one(@PathVariable Long id);
}

@RestController
@RequestMapping(Paths.BASE + "/hives")
public class HiveController implements HiveApi {
    private final HiveService service;
    HiveController(HiveService service) { this.service = service; }

    @GetMapping
    public List<Hive> all(@RequestParam(defaultValue = "20") int limit,
                          @RequestHeader(value = "X-Team", required = false) String team) {
        return service.all(limit);
    }

    public Hive one(Long id) { return service.find(id); }

    @PostMapping
    public ResponseEntity<Hive> add(@RequestBody Hive hive) {
        if (hive.name() == null) return ResponseEntity.badRequest().build();
        return ResponseEntity.status(HttpStatus.CREATED).body(service.save(hive));
    }

    @ResponseStatus(HttpStatus.NO_CONTENT)
    @RequestMapping(value = {"/{id}", "/{id}/all"}, method = RequestMethod.DELETE)
    public void drop(@PathVariable("id") long key) { }
}

class Paths { static final String BASE = "/api"; }
record Hive(Long id, String name) {}

@org.springframework.stereotype.Service
class HiveService {
    List<Hive> all(int n) { return List.of(); }
    Hive save(Hive h) { return h; }
    Hive find(Long id) { throw new HiveNotFound(id); }
}

class HiveNotFound extends RuntimeException { HiveNotFound(Long id) { super("no " + id); } }

@RestControllerAdvice
class Errors {
    record Problem(String text) {}
    @ExceptionHandler(HiveNotFound.class)
    @ResponseStatus(HttpStatus.NOT_FOUND)
    Problem missing(HiveNotFound e) { return new Problem(e.getMessage()); }
}
"#,
            ),
            (
                "src/main/resources/application.properties",
                "server.servlet.context-path=/shop\n",
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /shop/api/hives/{id}",
                "DELETE /shop/api/hives/{id}/all",
                "GET /shop/api/hives",
                "GET /shop/api/hives/{id}",
                "POST /shop/api/hives",
            ]
        );
        let all = api.op("GET /shop/api/hives");
        assert_eq!(params(all), ["header X-Team string", "query limit integer"]);
        assert_eq!(statuses(all), ["200 application/json array"]);
        let one = api.op("GET /shop/api/hives/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(
            statuses(one),
            ["200 application/json Hive", "404 application/json Problem"]
        );
        let add = api.op("POST /shop/api/hives");
        assert_eq!(body(add), "application/json Hive!");
        assert_eq!(statuses(add), ["201 application/json Hive", "400"]);
        assert_eq!(statuses(api.op("DELETE /shop/api/hives/{id}")), ["204"]);
        assert!(api.needs().is_empty());
    }

    #[test]
    fn filter_chain_rules_decide_about_logins() {
        let api = java(&[(
            "src/main/kotlin/a/App.kt",
            r#"
package a

import org.springframework.context.annotation.*
import org.springframework.http.HttpMethod
import org.springframework.security.config.annotation.web.builders.HttpSecurity
import org.springframework.security.config.annotation.web.invoke
import org.springframework.security.web.SecurityFilterChain
import org.springframework.web.bind.annotation.*

@Configuration
class Safety {
    @Bean
    fun chain(http: HttpSecurity): SecurityFilterChain {
        http {
            authorizeHttpRequests {
                authorize("/open/**", permitAll)
                authorize(anyRequest, authenticated)
            }
            oauth2ResourceServer { jwt { } }
        }
        return http.build()
    }
}

data class Note(val text: String, val tag: String?)

@RestController
class Notes {
    @GetMapping("/open/notes")
    fun open(): List<Note> = emptyList()

    @PutMapping("/notes/{id}", consumes = ["application/json"])
    fun put(@PathVariable id: String, @RequestParam tag: String?, @RequestBody note: Note) = note
}
"#,
        )]);
        assert_eq!(auth(api.op("GET /open/notes")), "none");
        let put = api.op("PUT /notes/{id}");
        assert_eq!(auth(put), "bearer");
        assert_eq!(params(put), ["path id string!", "query tag string"]);
        assert_eq!(statuses(put), ["200 application/json Note"]);
    }

    #[test]
    fn prefixes_from_the_configuration_and_stated_replies() {
        let api = java(&[(
            "src/main/java/a/App.java",
            r#"
package a;
import io.swagger.v3.oas.annotations.*;
import io.swagger.v3.oas.annotations.media.*;
import io.swagger.v3.oas.annotations.responses.*;
import org.springframework.web.bind.annotation.*;
import org.springframework.web.method.HandlerTypePredicate;
import org.springframework.web.servlet.config.annotation.*;

@org.springframework.context.annotation.Configuration
class Config implements WebMvcConfigurer {
    @Override
    public void configurePathMatch(PathMatchConfigurer configurer) {
        configurer.addPathPrefix("/v2", HandlerTypePredicate.forAnnotation(RestController.class));
    }
}

@RestController
class Trees {
    record Fault(String why) {}
    record Tree(String name) {}

    @Operation(summary = "One tree", operationId = "readTree")
    @ApiResponse(responseCode = "409", content = @Content(schema = @Schema(implementation = Fault.class)))
    @GetMapping("/trees/{name}")
    Tree one(@PathVariable String name) { return new Tree(name); }
}

@org.springframework.stereotype.Controller
class Pages {
    @GetMapping("/home")
    String home() { return "home"; }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /home", "GET /v2/trees/{name}"]);
        let one = api.op("GET /v2/trees/{name}");
        assert_eq!(one.operation_id.as_deref(), Some("readTree"));
        assert_eq!(
            statuses(one),
            ["200 application/json Tree", "409 application/json Fault"]
        );
        assert_eq!(statuses(api.op("GET /home")), ["200 text/html string"]);
    }
}
