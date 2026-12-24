//! Ktor: the routing DSL, type-safe resources, authentication and status pages.

use serde_json::json;

use super::servlet;
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Target, Val, Vm};
use crate::langs::oo::handler::{mime_named, Reading, BINARY, FORM, HTML, JSON, MULTIPART, TEXT};
use crate::langs::oo::ir::{anno, Class, Expr, Type};
use crate::langs::oo::room::Inside;
use crate::langs::oo::routes::{join, text, Dialect, Guard, Login, Origin, Web};
use crate::langs::oo::schema::is_simple;
use crate::langs::oo::status::status_of;
use crate::model::{Place, Scheme};

const APP: &str = "ktor";
/// Receiver of a handler: has `call`.
const CTX: &str = "ktor.ctx";
const CALL: &str = "ktor.call";
const REQ: &str = "ktor.request";
const RES: &str = "ktor.response";
/// 0 looks in path and query, 1 in the path, 2 in the query, 3 in a form.
const PARAMS: &str = "ktor.params";
const HEADERS: &str = "ktor.headers";
const COOKIES: &str = "ktor.cookies";
const SESSIONS: &str = "ktor.sessions";
/// Receivers of `install(Authentication) {}` and `install(StatusPages) {}`.
const AUTH: &str = "ktor.authentication";
const PROVIDER: &str = "ktor.provider";
const PAGES: &str = "ktor.pages";

pub(crate) struct Ktor;

impl Dialect for Ktor {
    fn packages(&self) -> &[&str] {
        &[
            "io.ktor.server",
            "io.ktor.application",
            "io.ktor.routing",
            "io.ktor.resources",
        ]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "routing",
            "route",
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "head",
            "options",
            "query",
            "handle",
            "authenticate",
            "install",
            "embeddedServer",
            "resource",
            "staticResources",
            "staticFiles",
            "static",
            "webSocket",
            "sse",
            "method",
            "param",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        match ty.simple() {
            // Loaded by name from the settings when nobody calls it.
            "Application" => {
                let node = w.node(APP, Origin::Made);
                Some(Val::Host(APP, node))
            }
            "Route" | "Routing" | "RootRoute" | "RoutingRoot" if ty.args.is_empty() => {
                let origin = if injected {
                    Origin::Injected
                } else {
                    Origin::Orphan
                };
                Some(Val::Host(APP, w.node(APP, origin)))
            }
            "ApplicationCall" | "RoutingCall" => Some(Val::Host(CALL, 0)),
            _ => None,
        }
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        let Val::Host(kind, id) = recv else {
            return None;
        };
        Some(match (*kind, name) {
            (CTX, "call" | "context") => Val::Host(CALL, 0),
            (CALL, "request") => Val::Host(REQ, 0),
            (CALL, "response") => Val::Host(RES, 0),
            (CALL, "parameters") => Val::Host(PARAMS, 0),
            (CALL, "pathParameters") => Val::Host(PARAMS, 1),
            (CALL | REQ, "queryParameters" | "rawQueryParameters") => Val::Host(PARAMS, 2),
            (CALL, "sessions") => Val::Host(SESSIONS, 0),
            (REQ, "headers") => Val::Host(HEADERS, 0),
            (REQ, "cookies") => Val::Host(COOKIES, 0),
            (RES, "headers" | "cookies") => Val::Host(RES, 0),
            (APP, "application" | "routing") => Val::Host(APP, *id),
            (APP, "environment" | "log" | "config") => Val::Unknown,
            (CALL, "principal") => {
                w.now()?;
                Val::Unknown
            }
            _ => return None,
        })
    }

    fn index(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, at: &[Val]) -> Option<Val> {
        let Val::Host(kind, id) = recv else {
            return None;
        };
        pick(w, kind, *id, at.first(), None)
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
        // `securityScheme`, `challenge` and the like of a provider.
        match to {
            Target::Member(Val::Host(PROVIDER | AUTH | PAGES, _), _) => true,
            Target::Member(Val::Host(RES, _), name) if name == "status" => {
                if let Some(now) = w.now() {
                    now.status_from(Some(val));
                }
                true
            }
            _ => false,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if c.name == "embeddedServer" && c.recv.is_none() {
            let node = w.node(APP, Origin::Made);
            let on = Val::Host(APP, node);
            for (_, v) in c.args.iter().filter(|(_, v)| v.is_fn()) {
                vm.invoke_on(w, v, on.clone(), Vec::new());
            }
            return Some(Val::Unknown);
        }
        let (kind, id) = target(frame, c)?;
        match kind {
            APP => app(w, vm, frame, c, id),
            CALL => call(w, vm, c),
            CTX if c.recv.is_none() => None,
            REQ => match c.name {
                "header" => Some(w.value(Place::Header, c.arg(0), None, false)),
                "receiveChannel" => Some(w.raw_body()),
                _ => None,
            },
            RES => {
                if c.name == "status" {
                    w.now()?.status_from(c.arg(0));
                }
                matches!(c.name, "status" | "header" | "append").then_some(Val::Null)
            }
            PARAMS | HEADERS | COOKIES => match c.name {
                "get" | "getOrFail" | "getAll" => {
                    let list = list_of_text();
                    let ty = if c.name == "getAll" {
                        Some(&list)
                    } else {
                        c.types.first()
                    };
                    let val = pick(w, kind, id, c.arg(0), ty)?;
                    if c.name == "getOrFail" {
                        require(w, c.str(0));
                    }
                    Some(val)
                }
                _ => None,
            },
            SESSIONS => {
                servlet::session_read(w);
                Some(
                    c.types
                        .first()
                        .map_or(Val::Unknown, |t| Val::Typed(t.clone())),
                )
            }
            AUTH => provider(w, vm, c),
            PROVIDER => provider_setting(w, c, id),
            PAGES => page(w, vm, c),
            _ => None,
        }
    }
}

/// `getOrFail` answers 400 when the parameter is missing.
fn require(w: &mut Web<'_>, name: Option<&str>) {
    if let (Some(name), Some(now)) = (name, w.now()) {
        for p in now.params.iter_mut().filter(|p| p.name == name) {
            p.required = true;
        }
    }
}

fn pick(
    w: &mut Web<'_>,
    kind: &str,
    id: usize,
    name: Option<&Val>,
    ty: Option<&Type>,
) -> Option<Val> {
    Some(match (kind, id) {
        (PARAMS, 0) => w.loose_value(name, ty),
        (PARAMS, 1) => w.value(Place::Path, name, ty, true),
        (PARAMS, 2) => w.value(Place::Query, name, ty, false),
        (PARAMS, _) => w.form_value(name, ty),
        (HEADERS, _) => w.value(Place::Header, name, ty, false),
        (COOKIES, _) => w.value(Place::Cookie, name, ty, false),
        _ => return None,
    })
}

/// A route path as the core writes it: optional and tail parameters.
fn template(path: &str) -> String {
    let parts: Vec<String> = path
        .split('/')
        .map(|part| match part {
            "{...}" => "*".to_owned(),
            _ => part.replace("...}", "}").replace("?}", "}?"),
        })
        .collect();
    parts.join("/")
}

fn app(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let block = c.last().filter(|v| v.is_fn()).cloned();
    let on = Val::Host(APP, id);
    match c.name {
        "routing" | "rateLimit" | "host" | "port" | "accept" | "contentType" | "localPort"
        | "cors" | "cacheOutput" => {
            // These select requests; what is inside keeps its path.
            vm.invoke_on(w, &block?, on, Vec::new());
        }
        // Routes for requests with this header or query parameter.
        "header" | "param" | "optionalParam" => {
            let place = match c.name {
                "header" => Place::Header,
                _ => Place::Query,
            };
            let mut schema = text();
            if let Some(value) = c.str(1) {
                schema["enum"] = json!([value]);
            }
            let mut reading = Reading::new();
            if let Some(name) = c.str(0) {
                reading.param(place, name, schema, c.name != "optionalParam");
            }
            let child = w.below(id, Some(String::new()));
            w.guard(child, Guard::read(reading, None));
            vm.invoke_on(w, &block?, Val::Host(APP, child), Vec::new());
        }
        "route" | "createRouteFromPath" => {
            let regex = matches!(c.arg(0), Some(Val::Sym(_) | Val::Unknown));
            let prefix = path_arg(w, frame, c, c.arg(0)).map(|p| template(&p));
            if regex && prefix.is_none() && block.is_none() {
                return me;
            }
            let child = w.below(id, prefix);
            w.nodes[child].method = c.arg(1).filter(|v| !v.is_fn()).and_then(method_of);
            if let Some(block) = block {
                vm.invoke_on(w, &block, Val::Host(APP, child), Vec::new());
            }
            return Some(Val::Host(APP, child));
        }
        "method" => {
            let child = w.below(id, Some(String::new()));
            w.nodes[child].method = c.arg(0).and_then(method_of);
            vm.invoke_on(w, &block?, Val::Host(APP, child), Vec::new());
        }
        "authenticate" => {
            let names: Vec<String> = c
                .args
                .iter()
                .filter(|(n, _)| n.as_deref().is_none_or(|n| n == "configurations"))
                .flat_map(|(_, v)| v.items())
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            let optional = c
                .named("optional")
                .is_some_and(|v| matches!(v, Val::Bool(true)))
                || c.named("strategy")
                    .and_then(Val::word)
                    .is_some_and(|s| s == "Optional");
            let names = if names.is_empty() {
                vec![String::new()]
            } else {
                names
            };
            let child = w.below(id, Some(String::new()));
            // An optional login does not lift the one needed around it.
            if !(optional && w.login_around(id)) {
                w.guard(child, Guard::login(Login::Named { names, optional }));
            }
            vm.invoke_on(w, &block?, Val::Host(APP, child), Vec::new());
        }
        "authentication" => {
            vm.invoke_on(w, &block?, Val::Host(AUTH, id), Vec::new());
        }
        "install" => install(w, vm, c, id),
        "resource" => {
            let ty = c.types.first()?.clone();
            let Some((path, _)) = resource(vm, &ty) else {
                w.need(&frame.scope.unit.file, c.line, ty.simple(), NO_RESOURCE);
                return me;
            };
            let child = w.below(id, Some(path));
            vm.invoke_on(w, &block?, Val::Host(APP, child), Vec::new());
        }
        "handle" => {
            let method = w.method_around(id).unwrap_or_else(|| "ANY".to_owned());
            endpoint(w, vm, frame, c, (id, &method, ""), &block?);
        }
        "webSocket" | "webSocketRaw" => {
            w.note("WebSocket endpoints are not listed as operations.");
        }
        "sse" => {
            let path = match c.arg(0) {
                Some(Val::Str(p)) => template(p),
                _ => String::new(),
            };
            let mut route = route(w.op(id, "GET", &path, frame, c.line), &Val::Unknown);
            route
                .reading
                .reply(Some(200), Some("text/event-stream"), Some(text()));
            w.route(id, route);
        }
        "staticResources" | "staticFiles" | "staticZip" | "staticFileSystem" => {
            if let Some(path) = path_arg(w, frame, c, c.arg(0)) {
                add_static(w, frame, c, id, &path);
            }
        }
        "static" => {
            let path = path_arg(w, frame, c, c.arg(0))?;
            add_static(w, frame, c, id, &path);
        }
        "singlePageApplication" | "intercept" | "openAPI" | "swaggerUI" | "monitor" => {}
        name => {
            let method = match name {
                "query" => "QUERY",
                name => verb(name)?,
            };
            let handler =
                block.or_else(|| c.last().filter(|v| matches!(v, Val::Sym(_))).cloned())?;
            // Type-safe routing: the path is on the resource class.
            if let Some(ty) = c.types.first() {
                if let Some((path, params)) = resource(vm, ty) {
                    let given = Val::Typed(ty.clone());
                    typed_endpoint(
                        w,
                        vm,
                        frame,
                        c,
                        (id, method, &path),
                        &handler,
                        (given, params),
                    );
                    return me;
                }
            }
            let unit = &frame.scope.unit;
            let by_type = [
                "io.ktor.server.resources",
                "io.ktor.server.locations",
                "io.ktor.locations",
            ]
            .iter()
            .any(|p| unit.imports_from(p));
            if let (Some(ty), true) = (c.types.first(), c.args.len() == 1) {
                // Only these take a type that is not the path but the body.
                if by_type || !matches!(method, "POST" | "PUT" | "PATCH") {
                    w.need(&unit.file, c.line, ty.simple(), NO_RESOURCE);
                    return me;
                }
            }
            let path = match c.arg(0) {
                Some(v) if v.is_fn() => String::new(),
                v => match path_arg(w, frame, c, v) {
                    Some(p) => template(&p),
                    None => return me,
                },
            };
            endpoint(w, vm, frame, c, (id, method, &path), &handler);
        }
    }
    me
}

fn add_static(w: &mut Web<'_>, frame: &Frame, c: &CallIn<'_>, id: usize, path: &str) {
    let path = join(path, "{static-content-path-parameter...}");
    let mut route = route(w.op(id, "GET", &path, frame, c.line), &Val::Unknown);
    let schema = json!({"type": "string", "format": "binary"});
    route.reading.reply(Some(200), Some("*/*"), Some(schema));
    w.route(id, route);
}

fn endpoint(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    at: (usize, &str, &str),
    handler: &Val,
) {
    // `post<Order>("/x") { order -> }` receives the body itself.
    let body = c.types.first().cloned();
    let given = match &body {
        Some(ty) => Val::Typed(ty.clone()),
        None => Val::Unknown,
    };
    let (mut reading, _) = w.handle(vm, handler, Some(Val::Host(CTX, 0)), vec![(None, given)]);
    if let Some(ty) = &body {
        let schema = w.schemas.of(ty);
        reading.body(JSON, schema, true);
    }
    reading.finish(None);
    let spot = Spot {
        frame,
        node: at.0,
        line: c.line,
    };
    register(w, spot, (at.1, at.2), handler, reading, None);
}

type Fields = Vec<(Place, String, Type, bool)>;

fn typed_endpoint(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    at: (usize, &str, &str),
    handler: &Val,
    (given, params): (Val, Fields),
) {
    let mut args = vec![(None, given)];
    // `post<Articles, NewArticle> { on, article -> }`
    let body = c.types.get(1);
    args.extend(body.map(|ty| (None, Val::Typed(ty.clone()))));
    let (mut reading, _) = w.handle(vm, handler, Some(Val::Host(CTX, 0)), args);
    if let Some(ty) = body {
        let schema = w.schemas.of(ty);
        reading.body(JSON, schema, true);
    }
    for (place, name, ty, required) in params {
        let schema = w.schemas.of(&ty);
        reading.param(place, &name, schema, required);
    }
    reading.finish(None);
    let spot = Spot {
        frame,
        node: at.0,
        line: c.line,
    };
    register(w, spot, (at.1, at.2), handler, reading, None);
}

const NO_RESOURCE: &str = "The path is on a class whose `@Resource` was not found as plain text.";

/// Path and parameters of a class with `@Resource`, the ones around it included.
fn resource(vm: &Vm<'_>, ty: &Type) -> Option<(String, Fields)> {
    let class = vm.prog.class(&ty.name)?.clone();
    resource_class(vm, &class)
}

fn resource_class(vm: &Vm<'_>, class: &std::rc::Rc<Class>) -> Option<(String, Fields)> {
    let _inside = Inside::enter(class)?;
    let scope = vm.prog.scope_of(class)?;
    let own = anno(&class.annos, "Resource").or_else(|| anno(&class.annos, "Location"))?;
    let path = own
        .value()
        .or_else(|| own.get("path"))
        .and_then(|e: &Expr| vm.text(e, &scope))?;
    let path = template(&path);
    let mut prefix = String::new();
    let mut fields: Fields = Vec::new();
    for field in class.fields.iter().filter(|f| f.param) {
        let Some(ty) = &field.ty else { continue };
        let ty = vm.prog.resolve(ty, &scope, &[]);
        let parent = vm.prog.class(&ty.name).cloned();
        if let Some(parent) = parent.filter(|p| anno(&p.annos, "Resource").is_some()) {
            let (p, f) = resource_class(vm, &parent)?;
            prefix = p;
            fields.extend(f);
            continue;
        }
        if !is_simple(vm.prog, &ty) {
            continue;
        }
        let in_path = path.contains(&format!("{{{}}}", field.name));
        let place = if in_path { Place::Path } else { Place::Query };
        let needed = !field.optional && !ty.nullable;
        fields.push((place, field.name.clone(), ty, needed));
    }
    Some((join(&prefix, &path), fields))
}

fn install(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, id: usize) {
    let Some(block) = c.last().filter(|v| v.is_fn()).cloned() else {
        return;
    };
    let plugin = c
        .arg(0)
        .map(crate::langs::oo::routes::handler_name)
        .unwrap_or_default();
    let on = match plugin.as_str() {
        "Authentication" => Val::Host(AUTH, id),
        "StatusPages" => Val::Host(PAGES, id),
        "Routing" | "RoutingRoot" => Val::Host(APP, id),
        // Other plugins add no routes.
        _ => return,
    };
    vm.invoke_on(w, &block, on, Vec::new());
}

/// `jwt("name") {}` and the other login methods.
fn provider(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let name = match c.arg(0) {
        Some(Val::Str(s)) => s.clone(),
        _ => String::new(),
    };
    let schemes = match c.name {
        "jwt" | "bearer" | "oauth" => vec![Scheme::Bearer],
        "basic" => vec![Scheme::Basic],
        "session" => vec![Scheme::Cookie("SESSION".to_owned())],
        "apiKey" => vec![Scheme::Header("X-Api-Key".to_owned())],
        "digest" | "form" | "ldap" | "register" | "provider" => Vec::new(),
        _ => return None,
    };
    w.providers.insert(name.clone(), schemes);
    let k = w.keep(crate::langs::oo::routes::Kept {
        text: Some(name),
        ..Default::default()
    });
    if let Some(block) = c.last().filter(|v| v.is_fn()) {
        // Only its settings are of interest, not what it does with a login.
        vm.invoke_on(w, block, Val::Host(PROVIDER, k), Vec::new());
    }
    Some(Val::Null)
}

fn provider_setting(w: &mut Web<'_>, c: &CallIn<'_>, k: usize) -> Option<Val> {
    if c.name == "authHeader" || c.name == "headerName" {
        if let (Some(name), Some(provider)) = (c.str(0), w.kept[k].text.clone()) {
            w.providers
                .insert(provider, vec![Scheme::Header(name.to_owned())]);
        }
    }
    matches!(
        c.name,
        "validate"
            | "verifier"
            | "challenge"
            | "authenticate"
            | "authHeader"
            | "urlProvider"
            | "providerLookup"
            | "skipWhen"
            | "headerName"
    )
    .then_some(Val::Null)
}

/// `exception<T> { call, cause -> }` of StatusPages.
fn page(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    if c.name != "exception" {
        return matches!(c.name, "status" | "statusFile" | "unhandled").then_some(Val::Null);
    }
    let ty = c.given_type().unwrap_or_else(|| Type::plain("Throwable"));
    let args = vec![(None, Val::Host(CALL, 0)), (None, Val::Typed(ty.clone()))];
    let (mut reading, _) = w.handle(vm, c.last()?, None, args);
    reading.finish(None);
    w.catcher(&ty.name, reading.replies);
    Some(Val::Null)
}

fn call(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let given = c.types.first().cloned().or_else(|| c.given_type());
    let status = c
        .named("status")
        .or_else(|| {
            c.args
                .iter()
                .map(|(_, v)| v)
                .find(|v| matches!(v, Val::Sym(_)) && status_of(v).is_some())
        })
        .cloned();
    let mime =
        c.named("contentType")
            .or_else(|| {
                c.args.iter().map(|(_, v)| v).find(
                    |v| matches!(v, Val::Sym(s) if !s.is_call && mime_named(&s.name).is_some()),
                )
            })
            .and_then(Val::word)
            .and_then(|m| mime_named(&m));
    if c.name.starts_with("respond") {
        if let (Some(s), Some(now)) = (&status, w.now()) {
            now.status_from(Some(s));
        }
        if let (Some(m), Some(now)) = (&mime, w.now()) {
            now.mime(m);
        }
    }
    match c.name {
        "respond" | "respondNullable" => {
            let message = c.named("message").cloned().or_else(|| {
                let own =
                    |v: &Val| Some(v).and_then(status_of) == status.as_ref().and_then(status_of);
                let mut rest = c.args.iter().filter(|(n, v)| {
                    n.is_none() && (status.is_none() || !own(v) || !matches!(v, Val::Sym(_)))
                });
                rest.next().map(|(_, v)| v.clone())
            });
            match message {
                Some(v) if !matches!(v, Val::Null) => w.send_value(vm, &v, 200, None),
                _ => w.now()?.send_nothing(200),
            }
        }
        "respondText" => w.now()?.send(200, TEXT, text()),
        "respondHtml" | "respondHtmlTemplate" | "respondTemplate" => {
            w.now()?.send(200, HTML, text());
        }
        "respondRedirect" => {
            let permanent = c.args.iter().any(|(_, v)| matches!(v, Val::Bool(true)));
            let now = w.now()?;
            now.status(Some(if permanent { 301 } else { 302 }));
            now.send_nothing(302);
        }
        "respondBytes"
        | "respondFile"
        | "respondOutputStream"
        | "respondBytesWriter"
        | "respondPath"
        | "respondResource"
        | "respondSource" => {
            let schema = json!({"type": "string", "format": "binary"});
            w.now()?.send(200, BINARY, schema);
        }
        "respondTextWriter" => w.now()?.send(200, TEXT, text()),
        "receive" | "receiveNullable" | "receiveOrNull" => {
            return Some(match given {
                Some(ty) => w.typed_body(JSON, &ty, c.name == "receive"),
                None => w.raw_body(),
            });
        }
        "receiveText" | "receiveStream" | "receiveChannel" => return Some(w.raw_body()),
        "receiveParameters" => {
            let now = w.now()?;
            now.body(FORM, json!({"type": "object", "properties": {}}), true);
            return Some(Val::Host(PARAMS, 3));
        }
        "receiveMultipart" => {
            let now = w.now()?;
            now.body(MULTIPART, json!({"type": "object"}), true);
            return Some(Val::Unknown);
        }
        "principal" | "authentication" => {
            return Some(given.map_or(Val::Unknown, Val::Typed));
        }
        "bodyAsText" => return Some(w.raw_body()),
        _ => return None,
    }
    Some(Val::Null)
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn nested_routes_login_and_error_pages() {
        let api = java(&[
            (
                "src/main/kotlin/a/Main.kt",
                r#"
package a

import io.ktor.server.application.*
import io.ktor.server.auth.*
import io.ktor.server.engine.*
import io.ktor.server.netty.*
import io.ktor.server.plugins.statuspages.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.http.*
import kotlinx.serialization.Serializable

@Serializable
data class Hive(val id: Int, val name: String, val note: String? = null)

class Missing : RuntimeException()

fun main() {
    embeddedServer(Netty, port = 8080) { module() }.start(wait = true)
}

fun Application.module() {
    install(Authentication) { jwt("keeper") { } }
    install(StatusPages) {
        exception<Missing> { call, cause -> call.respond(HttpStatusCode.NotFound) }
    }
    routing {
        route("/api") { hives() }
        get("/ping") { call.respondText("pong") }
    }
}
"#,
            ),
            (
                "src/main/kotlin/a/Hives.kt",
                r#"
package a

import io.ktor.server.auth.*
import io.ktor.server.request.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.http.*

private const val ID = "id"

fun Route.hives() {
    route("/hives") {
        get {
            val limit = call.request.queryParameters["limit"]?.toIntOrNull() ?: 20
            call.respond(listOf(Hive(1, "x")))
        }
        get("/{$ID}") {
            val id = call.parameters["id"]?.toInt() ?: return@get call.respond(HttpStatusCode.BadRequest)
            if (id == 0) throw Missing()
            call.respond(Hive(id, "x"))
        }
        authenticate("keeper") {
            post {
                val hive = call.receive<Hive>()
                call.respond(HttpStatusCode.Created, hive)
            }
        }
    }
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /api/hives",
                "GET /api/hives/{id}",
                "GET /ping",
                "POST /api/hives"
            ]
        );
        assert_eq!(params(api.op("GET /api/hives")), ["query limit integer"]);
        let one = api.op("GET /api/hives/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(statuses(one), ["200 application/json Hive", "400", "404"]);
        let post = api.op("POST /api/hives");
        assert_eq!(body(post), "application/json Hive!");
        assert_eq!(statuses(post), ["201 application/json Hive"]);
        assert_eq!(auth(post), "bearer");
        assert_eq!(statuses(api.op("GET /ping")), ["200 text/plain string"]);
        assert_eq!(
            api.schema("Hive")["required"],
            serde_json::json!(["id", "name"])
        );
    }

    #[test]
    fn resources_methods_and_modules_from_the_settings() {
        let api = java(&[
            (
                "src/main/kotlin/a/App.kt",
                r#"
package a

import io.ktor.resources.*
import io.ktor.server.application.*
import io.ktor.server.resources.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.http.*

@Resource("/articles")
class Articles(val sort: String? = "new") {
    @Resource("{id}")
    class Id(val parent: Articles = Articles(), val id: Long)
}

class NewArticle(val title: String)

fun Application.module() {
    routing {
        get<Articles.Id> { article -> call.respondText("x") }
        post<Articles, NewArticle> { _, article -> call.respondText(article.title) }
        delete<Elsewhere> { call.respondText("x") }
        route("/files/{name?}") {
            method(HttpMethod.Put) { handle { call.respond(HttpStatusCode.NoContent) } }
        }
    }
}
"#,
            ),
            (
                "src/main/resources/application.yaml",
                "ktor:\n  deployment:\n    rootPath: /blog\n",
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /blog/articles/{id}",
                "POST /blog/articles",
                "PUT /blog/files",
                "PUT /blog/files/{name}"
            ]
        );
        assert_eq!(
            params(api.op("GET /blog/articles/{id}")),
            ["path id integer!", "query sort string"]
        );
        assert_eq!(statuses(api.op("PUT /blog/files")), ["204"]);
        let post = api.op("POST /blog/articles");
        assert_eq!(body(post), "application/json NewArticle!");
        assert_eq!(params(post), ["query sort string"]);
        assert_eq!(api.needs().len(), 1);
    }
}
