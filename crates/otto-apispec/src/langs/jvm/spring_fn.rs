//! Spring's functional endpoints: `RouterFunctions` and the Kotlin router DSL.

use super::servlet;
use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{FORM, JSON, MULTIPART, TEXT};
use crate::langs::oo::ir::{Tongue, Type};
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{join, text, Dialect, Guard, Kept, Origin, Web};
use crate::model::Place;

/// Also the framework's name, which the settings for its paths go by.
const APP: &str = "spring";
/// A builder of springdoc: the last argument of its calls describes the route.
const DOCS: &str = "spring.docs";
const PRED: &str = "spring.predicate";
const REQ: &str = "spring.request";
/// 1 query parameters, 2 headers, 3 form fields, 4 cookies.
const PART: &str = "spring.part";

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: Some(200),
    absent: None,
};

pub(crate) struct SpringFn;

fn known(frame: &Frame) -> bool {
    frame
        .scope
        .unit
        .imports_from("org.springframework.web.reactive.function.server")
        || frame
            .scope
            .unit
            .imports_from("org.springframework.web.servlet.function")
}

impl Dialect for SpringFn {
    fn packages(&self) -> &[&str] {
        &[
            "org.springframework.web.reactive.function.server",
            "org.springframework.web.servlet.function",
        ]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "router", "coRouter",
            "nest", "route", "andRoute", "andNest", "path",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        match ty.simple() {
            "ServerRequest" if ty.name != "io.helidon.webserver.http.ServerRequest" => {
                Some(Val::Host(REQ, 0))
            }
            "RouterFunctionDsl" | "CoRouterFunctionDsl" | "RouterFunctions.Builder" => {
                Some(Val::Host(APP, w.node(APP, origin)))
            }
            _ => None,
        }
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        _line: u32,
    ) -> Option<Val> {
        if !known(frame) || !matches!(op, "and" | "or") {
            return None;
        }
        // Kotlin: `accept(JSON) and "/api"`.
        let a = predicate(w, left)?;
        let b = predicate(w, right)?;
        Some(both(w, a, b, op == "or"))
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(Val::Host(REQ, _)) => return request(w, c),
            Some(Val::Host(PART, id)) => return part(w, vm, c, *id),
            Some(Val::Host(PRED, k)) => {
                return match c.name {
                    "and" | "or" => {
                        let other = predicate(w, c.arg(0)?)?;
                        Some(both(w, *k, other, c.name == "or"))
                    }
                    "negate" => Some(Val::Host(PRED, w.keep(Kept::default()))),
                    "nest" => nest(w, vm, frame, c, *k),
                    // `(GET("/x") or POST("/x")).invoke { }`
                    "invoke" => {
                        let (_, id) = frame.host().filter(|h| h.0 == APP)?;
                        add(w, vm, frame, c, (id, *k), c.last()?);
                        Some(Val::Null)
                    }
                    _ => None,
                };
            }
            // `"/api".nest { }`
            Some(Val::Str(path))
                if c.name == "nest" && frame.host().is_some_and(|h| h.0 == APP) =>
            {
                let k = w.keep(Kept {
                    paths: vec![path.clone()],
                    ..Kept::default()
                });
                return nest(w, vm, frame, c, k);
            }
            _ => {}
        }
        if let Some(Val::Host(DOCS, id)) = c.recv {
            return described(w, vm, frame, c, *id);
        }
        if let Some((APP, id)) = target(frame, c) {
            if let Some(v) = builder(w, vm, frame, c, id) {
                return Some(v);
            }
        }
        if !known(frame) {
            return None;
        }
        if is_static(c, &["SpringdocRouteBuilder"]) && c.name == "route" {
            return Some(Val::Host(DOCS, w.node(APP, Origin::Made)));
        }
        let library = c.recv.is_none() || is_static(c, &["RouterFunctions", "RequestPredicates"]);
        if !library {
            return None;
        }
        match c.name {
            "router" | "coRouter" => {
                let node = w.node(APP, Origin::Made);
                vm.invoke_on(w, c.last()?, Val::Host(APP, node), Vec::new());
                Some(Val::Host(APP, node))
            }
            "route" if c.args.is_empty() => Some(Val::Host(APP, w.node(APP, Origin::Made))),
            "route" if c.args.len() == 2 => {
                let node = w.node(APP, Origin::Made);
                let k = predicate(w, c.arg(0)?)?;
                add(w, vm, frame, c, (node, k), c.arg(1)?);
                Some(Val::Host(APP, node))
            }
            "nest" if c.args.len() == 2 => {
                let node = w.node(APP, Origin::Made);
                let k = predicate(w, c.arg(0)?)?;
                for child in hosts_in(c.arg(1)?, APP) {
                    for prefix in prefixes(w, k) {
                        w.mount(child, node, prefix, Vec::new());
                    }
                }
                Some(Val::Host(APP, node))
            }
            "resources" => {
                let node = w.node(APP, Origin::Made);
                folder(w, frame, c, node);
                Some(Val::Host(APP, node))
            }
            _ => made_predicate(w, c),
        }
    }
}

/// A call on the builder of springdoc, which is the one of Spring with one argument
/// more: `.GET("/x", this::one, ops -> ops.operationId("one"))`.
fn described(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    id: usize,
) -> Option<Val> {
    let mut args = c.args.clone();
    let least = match c.name {
        "add" | "filter" | "before" | "after" | "onError" | "resources" => 1,
        _ => 2,
    };
    if args.len() > least && args.last().is_some_and(|(_, v)| v.is_fn()) {
        args.pop();
    }
    let plain = CallIn {
        recv: c.recv,
        name: c.name,
        types: c.types,
        args: &args,
        line: c.line,
    };
    let made = builder(w, vm, frame, &plain, id)?;
    // What it builds is a plain router.
    Some(match c.name {
        "build" => made,
        _ => Val::Host(DOCS, id),
    })
}

/// `GET("/x")`, `path("/x")`, `accept(JSON)` and so on.
fn made_predicate(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let kept = match c.name {
        "path" | "pathPrefix" => Kept {
            paths: c.str(0).map(str::to_owned).into_iter().collect(),
            flag: c.str(0).is_none(),
            ..Kept::default()
        },
        "method" | "methods" => Kept {
            methods: c.args.iter().filter_map(|(_, v)| method_of(v)).collect(),
            ..Kept::default()
        },
        "accept" | "contentType" | "headers" | "queryParam" | "param" | "all" | "pathExtension"
        | "version" => Kept::default(),
        name if name == name.to_uppercase() => Kept {
            methods: vec![verb(name)?.to_owned()],
            paths: c.str(0).map(str::to_owned).into_iter().collect(),
            // Without text the path is not known.
            flag: c.str(0).is_none(),
            ..Kept::default()
        },
        _ => return None,
    };
    Some(Val::Host(PRED, w.keep(kept)))
}

fn predicate(w: &mut Web<'_>, val: &Val) -> Option<usize> {
    match val {
        Val::Host(PRED, k) => Some(*k),
        Val::Str(path) => Some(w.keep(Kept {
            paths: vec![path.clone()],
            ..Kept::default()
        })),
        _ => None,
    }
}

fn both(w: &mut Web<'_>, a: usize, b: usize, either: bool) -> Val {
    let (a, b) = (choices(w, a), choices(w, b));
    let mut all = Vec::new();
    if either {
        all = a;
        all.extend(b);
    } else {
        for x in &a {
            for y in &b {
                let mut out = x.clone();
                out.flag |= y.flag;
                out.methods.extend(y.methods.iter().cloned());
                if let (Some(p), Some(q)) = (x.paths.first(), y.paths.first()) {
                    out.paths = vec![join(p, q)];
                } else if x.paths.is_empty() {
                    out.paths.clone_from(&y.paths);
                }
                all.push(out);
            }
        }
    }
    if let [_] = all.as_slice() {
        let k = w.keep(all.remove(0));
        return Val::Host(PRED, k);
    }
    let vals = all
        .into_iter()
        .map(|k| Val::Host(PRED, w.keep(k)))
        .collect();
    Val::Host(
        PRED,
        w.keep(Kept {
            vals,
            ..Kept::default()
        }),
    )
}

/// What a predicate may be: one thing, or either of several.
fn choices(w: &Web<'_>, k: usize) -> Vec<Kept> {
    if spent() {
        return Vec::new();
    }
    let kept = &w.kept[k];
    if kept.vals.is_empty() {
        return vec![kept.clone()];
    }
    let each = kept.vals.iter().filter_map(|v| host_id(Some(v), PRED));
    each.flat_map(|k| choices(w, k)).collect()
}

/// The paths a predicate puts before those of a nested router, `None` for one that
/// is not known.
fn prefixes(w: &Web<'_>, k: usize) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = Vec::new();
    for kept in choices(w, k) {
        let path = kept.paths.first().cloned();
        let path = path.or_else(|| (!kept.flag).then(String::new));
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// A router nested below a predicate.
fn nested(w: &mut Web<'_>, id: usize, k: usize) -> usize {
    let mut all = prefixes(w, k).into_iter();
    let child = w.below(id, all.next().flatten());
    for prefix in all {
        w.mount(child, id, prefix, Vec::new());
    }
    child
}

/// `resources("/labels/**", ...)`
fn folder(w: &mut Web<'_>, frame: &Frame, c: &CallIn<'_>, node: usize) {
    if let Some(pattern) = c.str(0) {
        let spot = Spot {
            frame,
            node,
            line: c.line,
        };
        files_like(w, spot, pattern);
    }
}

/// `predicate.nest { }` of the Kotlin DSL.
fn nest(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, k: usize) -> Option<Val> {
    let (kind, id) = frame.host()?;
    if kind != APP {
        return None;
    }
    let child = nested(w, id, k);
    w.nodes[child].method = w.kept[k].methods.first().cloned();
    vm.invoke_on(w, c.last()?, Val::Host(APP, child), Vec::new());
    Some(Val::Null)
}

fn builder(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let last = c.last();
    match c.name {
        "path" | "nest" if last.is_some_and(Val::is_fn) && c.args.len() == 2 => {
            let child = match c.arg(0) {
                Some(Val::Host(PRED, k)) => nested(w, id, *k),
                v => {
                    let prefix = path_arg(w, frame, c, v);
                    w.below(id, prefix)
                }
            };
            let on = Val::Host(APP, child);
            // A consumer of the builder, or a supplier of a router.
            let val = vm.invoke(w, last?, vec![(None, on)]);
            for made in hosts_in(&val, APP) {
                if made != child {
                    w.mount(made, child, Some(String::new()), Vec::new());
                }
            }
        }
        "nest" | "andNest" => {
            let k = predicate(w, c.arg(0)?)?;
            for child in hosts_in(last?, APP) {
                for prefix in prefixes(w, k) {
                    w.mount(child, id, prefix, Vec::new());
                }
            }
        }
        "add" | "and" | "andOther" => {
            for child in hosts_in(c.arg(0)?, APP) {
                w.mount(child, id, Some(String::new()), Vec::new());
            }
        }
        "route" | "andRoute" => {
            let k = predicate(w, c.arg(0)?)?;
            add(w, vm, frame, c, (id, k), last?);
        }
        "filter" | "before" => {
            let args = vec![(None, Val::Host(REQ, 0)), (None, Val::Unknown)];
            let (mut reading, val) = w.handle(vm, last?, None, args);
            for reply in answers(&w.schemas, vm, &val, STYLE) {
                if reply.status.is_some_and(|s| s >= 300) {
                    reading.answer(reply);
                }
            }
            let guard = Guard::read(reading, None);
            if guard.matters() {
                w.guard(id, guard);
            }
        }
        "onError" => {
            if let Some(ty) = c.given_type() {
                let args = vec![(None, Val::Typed(ty.clone())), (None, Val::Host(REQ, 0))];
                let (mut reading, val) = w.handle(vm, last?, None, args);
                for reply in answers(&w.schemas, vm, &val, STYLE) {
                    reading.answer(reply);
                }
                w.catcher(&ty.name, reading.replies);
            }
        }
        "resources" => folder(w, frame, c, id),
        "after" | "build" | "resource" | "withAttribute" | "withAttributes" => {}
        name if name == name.to_uppercase() && verb(name).is_some() => {
            // `GET("/x")` alone is a predicate, also inside the DSL.
            if c.args.len() < 2 && !last.is_some_and(Val::is_fn) {
                return None;
            }
            let mut kept = Kept {
                methods: vec![verb(name)?.to_owned()],
                ..Kept::default()
            };
            for (_, v) in &c.args[..c.args.len() - 1] {
                match v {
                    Val::Str(p) => kept.paths.push(p.clone()),
                    Val::Host(PRED, k) => {
                        if let Some(p) = w.kept[*k].paths.first().filter(|_| kept.paths.is_empty())
                        {
                            kept.paths.push(p.clone());
                        }
                    }
                    _ => kept.flag = true,
                }
            }
            let k = w.keep(kept);
            add(w, vm, frame, c, (id, k), last?);
        }
        _ => return None,
    }
    me
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    (node, k): (usize, usize),
    handler: &Val,
) {
    let all = choices(w, k);
    if all.iter().any(|k| k.flag && k.paths.is_empty()) {
        path_arg(w, frame, c, None);
        return;
    }
    let args = vec![(None, Val::Host(REQ, 0))];
    let on =
        (frame.scope.unit.tongue == Tongue::Kotlin && handler.is_fn()).then_some(Val::Host(REQ, 0));
    let (mut reading, val) = w.handle(vm, handler, on, args);
    for reply in answers(&w.schemas, vm, &val, STYLE) {
        reading.answer(reply);
    }
    reading.finish(None);
    let spot = Spot {
        frame,
        node,
        line: c.line,
    };
    for kept in all {
        let methods = match kept.methods.is_empty() {
            true => vec![w.method_around(node).unwrap_or_else(|| "ANY".to_owned())],
            false => kept.methods,
        };
        let path = kept.paths.first().cloned().unwrap_or_default();
        for method in &methods {
            register(w, spot, (method, &path), handler, reading.copy(), None);
        }
    }
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    Some(match c.name {
        "pathVariable" => w.value(Place::Path, first, None, true),
        "queryParam" | "queryParamOrNull" | "param" | "paramOrNull" => {
            w.value(Place::Query, first, None, false)
        }
        "pathVariables" => Val::Unknown,
        "queryParams" | "params" => Val::Host(PART, 1),
        "headers" => Val::Host(PART, 2),
        "cookies" => Val::Host(PART, 4),
        "bodyToMono" | "awaitBody" | "body" | "awaitBodyOrNull" | "bodyToMonoOrNull" => {
            match c.given_type() {
                Some(ty) => w.typed_body(JSON, &ty, !c.name.ends_with("OrNull")),
                None => w.raw_body(),
            }
        }
        "bodyToFlux" | "bodyToFlow" => match c.given_type() {
            Some(ty) => w.typed_body(JSON, &Type::array(ty), true),
            None => w.raw_body(),
        },
        "formData" | "awaitFormData" => {
            if let Some(now) = w.now() {
                now.body(
                    FORM,
                    serde_json::json!({"type": "object", "properties": {}}),
                    true,
                );
            }
            Val::Host(PART, 3)
        }
        "multipartData" | "awaitMultipartData" => {
            if let Some(now) = w.now() {
                now.body(MULTIPART, serde_json::json!({"type": "object"}), true);
            }
            Val::Unknown
        }
        "session" | "awaitSession" => {
            servlet::session_read(w);
            Val::Unknown
        }
        _ => return None,
    })
}

fn part(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let first = c.arg(0);
    match (id, c.name) {
        (1, "getFirst" | "get" | "getOrDefault") => Some(w.value(Place::Query, first, None, false)),
        (2, "firstHeader" | "header" | "getFirst") => {
            Some(w.value(Place::Header, first, None, false))
        }
        (2, "asHttpHeaders") => Some(Val::Host(PART, 2)),
        (4, "getFirst" | "get") => Some(w.value(Place::Cookie, first, None, false)),
        (3, "getFirst" | "get") => {
            if let (Some(name), Some(now)) = (c.str(0), w.now()) {
                now.form_field(name, text(), false);
            }
            Some(Val::Typed(text_type()))
        }
        // `formData().flatMap(form -> ...)`
        (3, "flatMap" | "map") => Some(vm.invoke(w, first?, vec![(None, Val::Host(PART, id))])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn nested_router_functions() {
        let api = java(&[(
            "src/main/java/a/Routes.java",
            r#"
package a;
import org.springframework.context.annotation.*;
import org.springframework.http.*;
import org.springframework.web.reactive.function.server.*;
import reactor.core.publisher.Mono;
import static org.springframework.web.reactive.function.server.RequestPredicates.*;
import static org.springframework.web.reactive.function.server.RouterFunctions.route;

@Configuration
class Routes {
    @Bean
    RouterFunction<ServerResponse> all(BoatHandler handler) {
        return route()
            .path("/boats", b -> b
                .GET("/{id}", accept(MediaType.APPLICATION_JSON), handler::one)
                .POST("", handler::add))
            .build();
    }

    @Bean
    RouterFunction<ServerResponse> old(BoatHandler handler) {
        return route(GET("/old").and(accept(MediaType.TEXT_PLAIN)), r -> ServerResponse.ok().bodyValue("x"))
            .andRoute(DELETE("/old/{id}"), r -> ServerResponse.noContent().build());
    }
}

record Boat(int id, String name) {}

@org.springframework.stereotype.Component
class BoatHandler {
    Mono<ServerResponse> one(ServerRequest request) {
        int id = Integer.parseInt(request.pathVariable("id"));
        return ServerResponse.ok().bodyValue(new Boat(id, "x"));
    }
    Mono<ServerResponse> add(ServerRequest request) {
        return request.bodyToMono(Boat.class)
            .flatMap(b -> ServerResponse.status(HttpStatus.CREATED).bodyValue(b));
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /old/{id}",
                "GET /boats/{id}",
                "GET /old",
                "POST /boats"
            ]
        );
        let one = api.op("GET /boats/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(statuses(one), ["200 application/json Boat"]);
        let add = api.op("POST /boats");
        assert_eq!(body(add), "application/json Boat!");
        assert_eq!(add.replies[0].status, Some(201));
        assert_eq!(statuses(api.op("DELETE /old/{id}")), ["204"]);
    }

    #[test]
    fn the_kotlin_router_dsl() {
        let api = java(&[(
            "src/main/kotlin/a/Routes.kt",
            r#"
package a

import org.springframework.context.annotation.*
import org.springframework.http.MediaType.APPLICATION_JSON
import org.springframework.web.reactive.function.server.*

data class Kite(val name: String)

@Configuration
class Routes(private val handler: KiteHandler) {
    @Bean
    fun api() = coRouter {
        "/api".nest {
            accept(APPLICATION_JSON).nest {
                GET("/kites", handler::all)
            }
            POST("/kites") { req -> ServerResponse.ok().bodyValueAndAwait(req.awaitBody<Kite>()) }
        }
    }
}

class KiteHandler {
    suspend fun all(request: ServerRequest): ServerResponse {
        request.queryParamOrNull("colour")
        return ServerResponse.ok().bodyValueAndAwait(listOf(Kite("a")))
    }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /api/kites", "POST /api/kites"]);
        assert_eq!(params(api.op("GET /api/kites")), ["query colour string"]);
        assert_eq!(body(api.op("POST /api/kites")), "application/json Kite!");
    }
}
