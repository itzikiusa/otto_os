//! Vert.x Web, and the reactive routes of Quarkus, which use its context.

use serde_json::json;

use crate::langs::oo::answers::body_schema;
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{mime_named, untold, Reading, BINARY, JSON, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{text, Dialect, Guard, Kept, Login, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::langs::oo::values::header_name;
use crate::model::{unknown_schema, Place, Scheme};

const APP: &str = "vertx";
const ROUTE: &str = "vertx.route";
pub(crate) const CTX: &str = "vertx.ctx";
const REQ: &str = "vertx.request";
const RES: &str = "vertx.response";
/// `params()` and `headers()` of a request.
const PARAMS: &str = "vertx.params";
const HEADERS: &str = "vertx.headers";

pub(crate) struct Vertx;

impl Dialect for Vertx {
    fn packages(&self) -> &[&str] {
        &[
            "io.vertx.ext.web",
            "io.vertx.mutiny.ext.web",
            "io.vertx.reactivex.ext.web",
            "io.vertx.rxjava3.ext.web",
        ]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "head",
            "options",
            "trace",
            "connect",
            "route",
            "router",
            "mountSubRouter",
            "subRouter",
            "getWithRegex",
            "postWithRegex",
            "putWithRegex",
            "deleteWithRegex",
            "patchWithRegex",
            "routeWithRegex",
            "handler",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        Some(match ty.simple() {
            "Router" => Val::Host(APP, w.node(APP, origin)),
            "RoutingContext" | "RoutingExchange" => Val::Host(CTX, 0),
            "HttpServerRequest" => Val::Host(REQ, 0),
            "HttpServerResponse" => Val::Host(RES, 0),
            _ => return None,
        })
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        let Val::Host(CTX, _) = recv else { return None };
        // Kotlin reads getters as properties.
        Some(match name {
            "bodyAsJson" | "bodyAsString" | "body" => w.raw_body(),
            _ => return None,
        })
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if c.recv.is_some() && is_static(c, &["Router"]) && c.name == "router" {
            return Some(Val::Host(APP, w.node(APP, Origin::Made)));
        }
        if let Some(v) = kotlin_json(w, vm, c) {
            return Some(v);
        }
        let (kind, id) = target(frame, c)?;
        match kind {
            APP => router(w, frame, c, id),
            ROUTE => part(w, vm, frame, c, id),
            CTX => context(w, vm, c),
            REQ => request(w, vm, c),
            RES => response(w, vm, c),
            PARAMS if matches!(c.name, "get" | "getAll") => Some(w.loose_value(c.arg(0), None)),
            HEADERS => match c.name {
                "get" => Some(w.value(Place::Header, c.arg(0), None, false)),
                "set" | "add" | "putHeader" => {
                    put_header(w, c);
                    Some(Val::Host(HEADERS, 0))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

/// `json { obj("id" to id, "tags" to array("a")) }` of the Kotlin extensions.
fn kotlin_json(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    if c.recv.is_some() {
        return None;
    }
    match (c.name, c.args.as_slice()) {
        ("json", [(_, block)]) if block.is_fn() => Some(vm.invoke(w, block, Vec::new())),
        ("array", list) => Some(Val::List(list.iter().map(|(_, v)| v.clone()).collect())),
        ("obj", pairs) => {
            let mut fields = Vec::new();
            for (_, pair) in pairs {
                let Val::List(pair) = pair else { return None };
                let [Val::Str(name), value] = pair.as_slice() else {
                    return None;
                };
                fields.push((name.clone(), value.clone()));
            }
            Some(Val::Map(fields))
        }
        _ => None,
    }
}

fn router(w: &mut Web<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    match c.name {
        "mountSubRouter" => {
            let prefix = path_arg(w, frame, c, c.arg(0));
            for child in hosts_in(c.arg(1)?, APP) {
                w.mount(child, id, prefix.as_deref().map(mount_point), Vec::new());
            }
            return Some(Val::Host(APP, id));
        }
        "errorHandler" | "allowForward" | "clear" | "modifiedHandler" => {
            return Some(Val::Host(APP, id));
        }
        _ => {}
    }
    let (base, regex) = match c.name.strip_suffix("WithRegex") {
        Some(base) => (base, true),
        None => (c.name, false),
    };
    let mut kept = Kept {
        node: id,
        line: c.line,
        ..Kept::default()
    };
    let mut at = 0;
    if base == "route" {
        if let Some(m) = c.arg(0).filter(|v| !matches!(v, Val::Str(_))) {
            match method_of(m) {
                Some(method) => {
                    kept.methods.push(method);
                    at = 1;
                }
                // `route(path)` with a path worked out at run time.
                None if c.args.len() == 1 => {}
                None => return None,
            }
        }
    } else {
        let method = verb(base).or((base == "connect").then_some("CONNECT"))?;
        kept.methods.push(method.to_owned());
    }
    if let Some(v) = c.arg(at) {
        // Kotlin: `router.get("/x") { ctx -> }` does not exist; a path is text.
        match path_arg(w, frame, c, Some(v)) {
            Some(p) if regex => match regex_path(&p) {
                Some(p) => kept.paths.push(p),
                None => {
                    let file = frame.file();
                    w.need(
                        &file,
                        c.line,
                        &p,
                        "This route is a regular expression without a plain path.",
                    );
                    kept.flag = true;
                }
            },
            Some(p) => kept.paths.push(p),
            // Reported; its handlers have no route.
            None => kept.flag = true,
        }
    }
    let k = w.keep(kept);
    Some(Val::Host(ROUTE, k))
}

fn mount_point(path: &str) -> String {
    path.trim_end_matches('*').trim_end_matches('/').to_owned()
}

/// A call on a route that is being put together.
fn part(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, k: usize) -> Option<Val> {
    let me = Some(Val::Host(ROUTE, k));
    match c.name {
        "path" => {
            if let Some(p) = path_arg(w, frame, c, c.arg(0)) {
                w.kept[k].paths.push(p);
            }
        }
        "pathRegex" => match c.str(0).and_then(regex_path) {
            Some(p) => w.kept[k].paths.push(p),
            None => {
                let file = frame.file();
                w.need(
                    &file,
                    c.line,
                    "pathRegex(...)",
                    "This route has no plain path.",
                );
                w.kept[k].flag = true;
            }
        },
        "method" => {
            let method = method_of(c.arg(0)?)?;
            w.kept[k].methods.push(method);
        }
        "produces" => w.kept[k].text = c.str(0).and_then(mime_named),
        "subRouter" => {
            let kept = w.kept[k].clone();
            let prefix = match kept.paths.first() {
                Some(p) => Some(mount_point(p)),
                None => (!kept.flag).then(String::new),
            };
            for child in hosts_in(c.arg(0)?, APP) {
                w.mount(child, kept.node, prefix.clone(), Vec::new());
            }
        }
        "handler" | "blockingHandler" | "respond" | "coroutineHandler" | "suspendHandler"
        | "coHandler" => {
            // The program's own extension calls `handler` in the end.
            if c.name.contains('H') && !vm.prog.functions(c.name, &frame.scope).is_empty() {
                return None;
            }
            for handler in c.arg(0)?.items() {
                handle(w, vm, frame, c, k, &handler);
            }
        }
        "failureHandler" | "consumes" | "order" | "last" | "putMetadata" | "setName" | "enable"
        | "disable" | "useNormalizedPath" | "virtualHost" => {}
        _ => return None,
    }
    me
}

/// The login a handler of the library asks for.
fn library_guard(val: &Val) -> Option<Login> {
    let Val::Sym(s) = val else { return None };
    let mut at = s;
    while let Some(Val::Sym(up)) = &at.recv {
        if !up.is_call {
            break;
        }
        at = up;
    }
    let owner = match &at.recv {
        Some(Val::Sym(o)) => o.name.as_str(),
        _ => at.name.as_str(),
    };
    Some(Login::Need(match owner {
        "JWTAuthHandler" | "OAuth2AuthHandler" => vec![Scheme::Bearer],
        "BasicAuthHandler" => vec![Scheme::Basic],
        "APIKeyHandler" => {
            let name = (s.name == "header").then(|| s.args.first()).flatten();
            let name = name.and_then(|(_, v)| header_name(v));
            vec![Scheme::Header(
                name.unwrap_or_else(|| "X-API-KEY".to_owned()),
            )]
        }
        "RedirectAuthHandler" | "FormLoginHandler" => {
            vec![Scheme::Cookie("vertx-web.session".to_owned())]
        }
        "ChainAuthHandler" | "DigestAuthHandler" | "WebAuthnHandler" | "OtpAuthHandler" => {
            Vec::new()
        }
        _ => return None,
    }))
}

fn is_static_handler(val: &Val) -> bool {
    let mut at = val.clone();
    while let Val::Sym(s) = at {
        if s.name == "StaticHandler" {
            return true;
        }
        match &s.recv {
            Some(v) => at = v.clone(),
            None => return false,
        }
    }
    false
}

/// A handler of the library that answers every request it gets.
fn answers_alone(val: &Val) -> bool {
    const NAMES: &[&str] = &[
        "SockJSHandler",
        "GraphQLHandler",
        "GraphiQLHandler",
        "GraphiQLRouter",
        "HealthCheckHandler",
        "PrometheusScrapingHandler",
    ];
    let mut at = val.clone();
    while let Val::Sym(s) = at {
        if NAMES.contains(&s.name.as_str()) {
            return true;
        }
        match &s.recv {
            Some(v) => at = v.clone(),
            None => return false,
        }
    }
    false
}

/// A handler joins a route: it is a filter, or it answers.
fn handle(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, k: usize, handler: &Val) {
    let kept = w.kept[k].clone();
    if is_static_handler(handler) {
        let spot = Spot {
            frame,
            node: kept.node,
            line: kept.line,
        };
        if kept.paths.is_empty() && !kept.flag {
            files(w, spot, "");
        }
        for path in &kept.paths {
            files(w, spot, path);
        }
        return;
    }
    let whole = kept.paths.is_empty() && !kept.flag;
    let login = library_guard(handler);
    if !whole && answers_alone(handler) {
        let mut reading = Reading::new();
        reading.replies.push(untold(None));
        add(w, frame, k, handler, reading, None);
        return;
    }
    let library = matches!(handler, Val::Sym(_));
    let reading = if library {
        Reading::new()
    } else {
        let respond = c.name == "respond";
        let (mut reading, val) = w.handle(
            vm,
            handler,
            receiver(frame, Val::Host(CTX, 0)),
            vec![(None, Val::Host(CTX, 0))],
        );
        if respond {
            let (schema, _) = body_schema(&w.schemas, vm, &val);
            reading.send(200, JSON, schema);
        }
        reading
    };
    let passes_on = reading.words.contains("next");
    let any_method = kept.methods.is_empty();
    let filter = whole || library || (any_method && passes_on) || (any_method && login.is_some());
    if any_method && filter || whole {
        let on = kept.paths.first().map(|p| deep(p));
        let guard = Guard {
            login: login.or_else(|| {
                let (rejects, keys) = reading.login();
                rejects.then_some(Login::Need(keys))
            }),
            on,
            reading: (!library).then(|| std::rc::Rc::new(reading)),
        };
        if guard.matters() {
            w.guard(kept.node, guard);
        }
        return;
    }
    if kept.flag && kept.paths.is_empty() {
        return;
    }
    add(w, frame, k, handler, reading, login);
}

/// Add the routes of a finished chain, or join a further handler to them.
fn add(
    w: &mut Web<'_>,
    frame: &Frame,
    k: usize,
    handler: &Val,
    mut reading: Reading,
    login: Option<Login>,
) {
    let kept = w.kept[k].clone();
    if let Some(mime) = &kept.text {
        for r in &mut reading.replies {
            if r.schema.is_some() || r.unknown {
                r.mime = Some(mime.clone());
            }
        }
    }
    let known = kept.vals.first().and_then(|v| match v {
        Val::Int(n) => usize::try_from(*n).ok(),
        _ => None,
    });
    if let Some(from) = known {
        for route in w.routes_from(kept.node, from) {
            if route.op.line != kept.line {
                continue;
            }
            route.reading.absorb(&reading);
            route.reading.add_bodies(&reading);
            route.reading.keys.extend(reading.keys.iter().cloned());
            route.reading.words.extend(reading.words.iter().cloned());
            if login.is_some() {
                route.login.clone_from(&login);
            }
            let name = crate::langs::oo::routes::handler_name(handler);
            if !name.is_empty() {
                route.op.handler = name;
            }
        }
        return;
    }
    let from = i64::try_from(w.route_count(kept.node)).unwrap_or(0);
    w.kept[k].vals = vec![Val::Int(from)];
    let spot = Spot {
        frame,
        node: kept.node,
        line: kept.line,
    };
    let methods = if kept.methods.is_empty() {
        vec!["ANY".to_owned()]
    } else {
        kept.methods.clone()
    };
    for path in &kept.paths {
        for method in &methods {
            let mut own = Reading::new();
            own.absorb(&reading);
            own.take_request(&reading);
            own.keys.clone_from(&reading.keys);
            own.words.clone_from(&reading.words);
            own.notes.clone_from(&reading.notes);
            own.loose.clone_from(&reading.loose);
            let path = typed_params(w, path, &mut own);
            register(w, spot, (method, &path), handler, own, login.clone());
        }
    }
}

/// `:id::integer` gives the type of a path parameter.
fn typed_params(w: &Web<'_>, path: &str, reading: &mut Reading) -> String {
    let mut out = Vec::new();
    for part in path.split('/') {
        match part.strip_prefix(':').and_then(|p| p.split_once("::")) {
            Some((name, ty)) => {
                let schema = match ty {
                    "integer" => w.schemas.of(&Type::plain("long")),
                    "number" => w.schemas.of(&Type::plain("double")),
                    "boolean" => w.schemas.of(&Type::plain("boolean")),
                    "uuid" => w.schemas.of(&Type::plain("UUID")),
                    _ => text(),
                };
                reading.param(Place::Path, name, schema, true);
                out.push(format!(":{name}"));
            }
            None => out.push(part.to_owned()),
        }
    }
    out.join("/")
}

pub(crate) fn context(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    let me = Some(Val::Host(CTX, 0));
    Some(match c.name {
        "request" => Val::Host(REQ, 0),
        "response" => Val::Host(RES, 0),
        "pathParam" => w.value(Place::Path, first, None, true),
        "pathParams" => Val::Host(PARAMS, 0),
        "queryParam" => w.value(Place::Query, first, Some(&list_of_text()), false),
        "queryParams" => Val::Host(PARAMS, 1),
        "getCookie" => w.value(Place::Cookie, first, None, false),
        "body" | "getBody" | "getBodyAsJson" | "getBodyAsString" => w.raw_body(),
        "getBodyAsJsonArray" => {
            w.array_body();
            w.raw_body()
        }
        "fileUploads" => w.uploads(),
        "json" | "jsonAndForget" => {
            w.send_value(vm, first?, 200, Some(JSON));
            return me;
        }
        "end" | "endAndForget" => {
            send_text(w, vm, first);
            return me;
        }
        "redirect" => {
            let now = w.now()?;
            now.status(Some(302));
            now.send_nothing(302);
            return me;
        }
        "fail" => {
            let status = first.and_then(status_of);
            let error = c.last().filter(|v| status_of(v).is_none()).cloned();
            match (status, error) {
                (None, Some(e)) => {
                    let list = w.throw_of(vm, &e);
                    let now = w.now()?;
                    if list.is_empty() {
                        now.reply(Some(500), Some(TEXT), Some(unknown_schema()));
                    }
                    for throw in list {
                        now.throws.push(throw);
                    }
                    now.stop();
                }
                _ => {
                    let now = w.now()?;
                    now.reply(Some(status.unwrap_or(500)), None, None);
                    now.stop();
                }
            }
            Val::Null
        }
        "next" => {
            w.now()?.words.insert("next".to_owned());
            Val::Null
        }
        _ => return None,
    })
}

/// `end(text)` or `end()`.
fn send_text(w: &mut Web<'_>, vm: &Vm<'_>, val: Option<&Val>) {
    match val.filter(|v| !v.is_fn()) {
        Some(v) => {
            let (schema, mime) = body_schema(&w.schemas, vm, v);
            let written = crate::langs::oo::answers::written_json(v).is_some();
            let mime = if written { JSON.to_owned() } else { mime };
            if let Some(now) = w.now() {
                now.send(200, &mime, schema);
            }
        }
        None => {
            if let Some(now) = w.now() {
                if !now.all_sent() {
                    now.send_nothing(200);
                }
            }
        }
    }
}

fn put_header(w: &mut Web<'_>, c: &CallIn<'_>) {
    let is_type = c
        .arg(0)
        .and_then(header_name)
        .is_some_and(|n| n.eq_ignore_ascii_case("content-type"));
    let mime = c.arg(1).and_then(Val::word).and_then(|m| mime_named(&m));
    if let (true, Some(mime), Some(now)) = (is_type, mime, w.now()) {
        now.mime(&mime);
    }
}

fn request(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    Some(match c.name {
        "getParam" => w.loose_value(first, None),
        "params" => Val::Host(PARAMS, 0),
        "getHeader" => w.value(Place::Header, first, None, false),
        "headers" => Val::Host(HEADERS, 0),
        "getCookie" => w.value(Place::Cookie, first, None, false),
        "getFormAttribute" => w.form_value(first, None),
        "body" | "bodyHandler" => {
            let body = w.raw_body();
            if let Some(f) = c.last().filter(|v| v.is_fn()) {
                vm.invoke(w, f, vec![(None, body.clone())]);
            }
            body
        }
        "response" => Val::Host(RES, 0),
        _ => return None,
    })
}

fn response(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    let me = Some(Val::Host(RES, 0));
    match c.name {
        "setStatusCode" => w.now()?.status_from(first),
        "putHeader" => put_header(w, c),
        "headers" => return Some(Val::Host(HEADERS, 1)),
        "json" => w.send_value(vm, first?, 200, Some(JSON)),
        "end" | "endAndForget" | "endAndAwait" | "send" => send_text(w, vm, first),
        "sendFile" => {
            w.now()?
                .send(200, BINARY, json!({"type": "string", "format": "binary"}));
        }
        "write" => {
            let now = w.now()?;
            if !now.all_sent() {
                now.send(200, TEXT, unknown_schema());
            }
        }
        "setStatusMessage" | "setChunked" | "addCookie" | "removeCookie" => {}
        _ => return None,
    }
    me
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn regular_expressions_with_plain_paths() {
        assert_eq!(
            regex_path("\\/orders\\/(?<id>[0-9]+)").as_deref(),
            Some("/orders/{id}")
        );
        assert_eq!(regex_path("/a/([^/]+)").as_deref(), Some("/a/{param0}"));
        assert_eq!(regex_path(".*foo"), None);
    }

    #[test]
    fn routers_filters_and_sub_routers() {
        let api = java(&[(
            "src/main/java/a/MainVerticle.java",
            r#"
package a;
import io.vertx.core.AbstractVerticle;
import io.vertx.ext.web.Router;
import io.vertx.ext.web.RoutingContext;
import io.vertx.ext.web.handler.*;

public class MainVerticle extends AbstractVerticle {
    @Override
    public void start() {
        Router router = Router.router(vertx);
        router.route().handler(BodyHandler.create());
        router.get("/health").handler(ctx -> ctx.response().end("ok"));
        router.route("/api/*").handler(JWTAuthHandler.create(provider));
        router.route("/api/*").subRouter(orders());
        router.route(HttpMethod.PUT, "/raw/:id").handler(this::raw);
        router.getWithRegex("\\/pages\\/(?<slug>[a-z]+)").handler(ctx -> ctx.next());
        vertx.createHttpServer().requestHandler(router).listen(8080);
    }

    private Router orders() {
        Router r = Router.router(vertx);
        r.get("/orders/:id").handler(this::one);
        r.post("/orders").consumes("application/json").handler(this::create);
        return r;
    }

    private void one(RoutingContext ctx) {
        int id = Integer.parseInt(ctx.request().getParam("id"));
        String view = ctx.request().getParam("view");
        service.load(id).onSuccess(o -> {
            if (o == null) {
                ctx.response().setStatusCode(404).end();
            } else {
                ctx.json(new JsonObject().put("id", id).put("note", "x"));
            }
        }).onFailure(ctx::fail);
    }

    private void create(RoutingContext ctx) {
        Order order = ctx.body().asJsonObject().mapTo(Order.class);
        ctx.response().setStatusCode(201).putHeader("content-type", "application/json").end(Json.encode(order));
    }

    private void raw(RoutingContext ctx) {
        String name = ctx.body().asJsonObject().getString("name");
        ctx.response().setStatusCode(204).end();
    }

    public static class Order { public long id; }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /api/orders/{id}",
                "GET /health",
                "GET /pages/{slug}",
                "POST /api/orders",
                "PUT /raw/{id}",
            ]
        );
        let one = api.op("GET /api/orders/{id}");
        assert_eq!(params(one), ["path id integer!", "query view string"]);
        assert_eq!(auth(one), "bearer");
        assert!(statuses(one).contains(&"200 application/json object".to_owned()));
        assert!(statuses(one).contains(&"404".to_owned()));
        let create = api.op("POST /api/orders");
        assert_eq!(body(create), "application/json Order!");
        assert_eq!(statuses(create), ["201 application/json Order"]);
        let raw = api.op("PUT /raw/{id}");
        assert_eq!(body(raw), "application/json object!");
        assert_eq!(statuses(raw), ["204"]);
        assert_eq!(auth(raw), "none");
    }
}
