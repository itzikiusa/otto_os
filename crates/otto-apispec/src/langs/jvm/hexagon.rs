//! Hexagon: `path("/x") { get { ok() } }`.

use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{mime_named, JSON, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{Dialect, Guard, Origin, Web};
use crate::langs::oo::status::{status_named, status_of};
use crate::model::Place;

const APP: &str = "hexagon";
const CTX: &str = "hexagon.ctx";
const REQ: &str = "hexagon.request";
/// 1 the path, 2 the query, 3 headers, 4 the form, 5 cookies.
const PARAMS: &str = "hexagon.params";

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: None,
    absent: None,
};

pub(crate) struct Hexagon;

impl Dialect for Hexagon {
    fn packages(&self) -> &[&str] {
        &["com.hexagontk"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "path",
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "head",
            "options",
            "trace",
            "on",
            "Get",
            "Post",
            "Put",
            "Patch",
            "Delete",
            "PathHandler",
            "serve",
            "HttpServer",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        match ty.simple() {
            "HandlerBuilder" | "ServerBuilder" => Some(Val::Host(APP, w.node(APP, origin))),
            "HttpContext" | "HttpServerContext" => Some(Val::Host(CTX, 0)),
            _ => None,
        }
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        Some(match (recv, name) {
            (Val::Host(CTX, _), "request") => Val::Host(REQ, 0),
            (Val::Host(CTX | REQ, _), "pathParameters") => Val::Host(PARAMS, 1),
            (Val::Host(CTX | REQ, _), "queryParameters") => Val::Host(PARAMS, 2),
            (Val::Host(CTX | REQ, _), "headers") => Val::Host(PARAMS, 3),
            (Val::Host(CTX | REQ, _), "formParameters") => Val::Host(PARAMS, 4),
            (Val::Host(CTX | REQ, _), "cookies" | "cookiesMap") => Val::Host(PARAMS, 5),
            (Val::Host(CTX | REQ, _), "partsMap" | "parts") => w.uploads(),
            (Val::Host(REQ, _), "body") => w.raw_body(),
            _ => return None,
        })
    }

    fn index(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, at: &[Val]) -> Option<Val> {
        let Val::Host(PARAMS, id) = recv else {
            return None;
        };
        parameter(w, *id, at.first())
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if let Some(Val::Host(PARAMS, id)) = c.recv {
            return match c.name {
                "get" | "require" | "getValue" => {
                    let val = parameter(w, *id, c.arg(0));
                    if c.name == "require" {
                        if let (Some(name), Some(now)) = (c.str(0), w.now()) {
                            for p in now.params.iter_mut().filter(|p| p.name == name) {
                                p.required = true;
                            }
                        }
                    }
                    val
                }
                _ => None,
            };
        }
        if let (Some(Val::Host(REQ, _)), []) = (c.recv, c.args.as_slice()) {
            return match c.name {
                "bodyString" => Some(w.raw_body()),
                name => self.member(w, vm, c.recv?, name),
            };
        }
        if let Some((CTX, _)) = target(frame, c) {
            return reply(w, vm, c);
        }
        if !frame.scope.unit.imports_from("com.hexagontk") {
            return None;
        }
        let around = match c.recv {
            Some(Val::Host(APP, id)) => Some(*id),
            Some(_) => return None,
            None => frame.host().filter(|(k, _)| *k == APP).map(|(_, id)| id),
        };
        // `Get("/x") { }` makes a handler of its own, wherever it stands.
        let own = c.name.starts_with(char::is_uppercase);
        app(w, vm, frame, c, around.filter(|_| !own))
    }
}

fn parameter(w: &mut Web<'_>, id: usize, name: Option<&Val>) -> Option<Val> {
    let place = match id {
        1 => Place::Path,
        2 => Place::Query,
        3 => Place::Header,
        5 => Place::Cookie,
        _ => return Some(w.form_value(name, None)),
    };
    Some(w.value(place, name, None, false))
}

fn app(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    around: Option<usize>,
) -> Option<Val> {
    let block = c.last().filter(|v| v.is_fn()).cloned();
    match c.name {
        "path" | "PathHandler" => {
            let inner = |v: &Val| v.is_fn() || !hosts_in(v, APP).is_empty();
            let prefix = match c.arg(0) {
                Some(v) if inner(v) => Some(String::new()),
                v => path_arg(w, frame, c, v),
            };
            let child = match around {
                Some(id) => w.below(id, prefix),
                None => {
                    let child = w.node(APP, Origin::Made);
                    w.nodes[child].prefix = prefix?;
                    child
                }
            };
            for (_, v) in c.args {
                for inner in hosts_in(v, APP) {
                    w.mount(inner, child, Some(String::new()), Vec::new());
                }
            }
            if let Some(block) = block {
                vm.invoke_on(w, &block, Val::Host(APP, child), Vec::new());
            }
            return Some(Val::Host(APP, child));
        }
        "serve" | "HttpServer" => {
            let node = w.node(APP, Origin::Made);
            for (_, v) in c.args {
                for inner in hosts_in(v, APP) {
                    w.mount(inner, node, Some(String::new()), Vec::new());
                }
            }
            if let Some(block) = block {
                vm.invoke_on(w, &block, Val::Host(APP, node), Vec::new());
            }
            return Some(Val::Unknown);
        }
        "use" => {
            for (_, v) in c.args {
                for inner in hosts_in(v, APP) {
                    w.mount(inner, around?, Some(String::new()), Vec::new());
                }
            }
            return Some(Val::Null);
        }
        "ws" => {
            w.note("WebSocket endpoints are not listed as operations.");
            return Some(Val::Null);
        }
        "before" | "filter" => {
            let id = around?;
            let on = c.str(0).map(str::to_owned);
            let (mut reading, val) = w.handle(vm, &block?, Some(Val::Host(CTX, 0)), Vec::new());
            for r in answers(&w.schemas, vm, &val, STYLE) {
                if r.status.is_some_and(|s| s >= 300) {
                    reading.answer(r);
                }
            }
            let guard = Guard::read(reading, on);
            if guard.matters() {
                w.guard(id, guard);
            }
            return Some(Val::Null);
        }
        "exception" => {
            let ty = c.given_type()?;
            let (mut reading, _) = w.handle(vm, &block?, Some(Val::Host(CTX, 0)), Vec::new());
            reading.finish(None);
            w.catcher(&ty.name, reading.replies);
            return Some(Val::Null);
        }
        "after" => return Some(Val::Null),
        _ => {}
    }
    // `get("/assets/*", UrlCallback(url))` serves a folder.
    if let (Some(Val::Sym(s)), Some(path)) = (c.last(), c.str(0)) {
        if matches!(s.name.as_str(), "UrlCallback" | "FileCallback") && c.args.len() == 2 {
            let node = around.unwrap_or_else(|| w.node(APP, Origin::Made));
            let line = c.line;
            files(w, Spot { frame, node, line }, path);
            return Some(Val::Host(APP, node));
        }
    }
    let handler = block?;
    let (methods, path) = match c.name {
        "on" => {
            // Only with a path is it a route; the rest are filters.
            if c.named("status").is_some() || c.named("exception").is_some() {
                return Some(Val::Null);
            }
            let path = c.args.iter().find_map(|(_, v)| v.as_str())?.to_owned();
            let mut methods = Vec::new();
            for (_, v) in c.args {
                methods.extend(v.items().iter().filter_map(method_of));
            }
            methods.dedup();
            if methods.is_empty() {
                methods.push("ANY".to_owned());
            }
            (methods, path)
        }
        name => {
            let method = verb(name)?.to_owned();
            let path = match c.arg(0) {
                Some(v) if v.is_fn() => String::new(),
                v => path_arg(w, frame, c, v)?,
            };
            (vec![method], path)
        }
    };
    let node = around.unwrap_or_else(|| w.node(APP, Origin::Made));
    let args = vec![(None, Val::Host(CTX, 0))];
    let (mut reading, _) = w.handle(vm, &handler, Some(Val::Host(CTX, 0)), args);
    reading.finish(None);
    let spot = Spot {
        frame,
        node,
        line: c.line,
    };
    for method in &methods {
        register(w, spot, (method, &path), &handler, reading.copy(), None);
    }
    Some(Val::Host(APP, node))
}

/// `ok("x")`, `created(body, contentType = ...)`, `send(NOT_FOUND_404, body)`.
fn reply(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let is_type = |v: &Val| {
        matches!(v, Val::Sym(s) if s.name == "ContentType")
            || v.word()
                .is_some_and(|m| mime_named(&m).is_some() && !matches!(v, Val::Str(_)))
    };
    let mime = c
        .args
        .iter()
        .find(|(n, v)| n.as_deref() == Some("contentType") || is_type(v));
    let mime = mime.and_then(|(_, v)| match v {
        Val::Sym(s) if s.is_call => s.args.first().and_then(|(_, v)| v.word()),
        v => v.word(),
    });
    let mime = mime.and_then(|m| mime_named(&m));
    let (status, body) = match c.name {
        "send" | "response" => {
            let status = c.args.iter().find_map(|(_, v)| status_of(v));
            let body = c.named("body").or_else(|| {
                c.args
                    .iter()
                    .find(|(n, v)| n.is_none() && status_of(v).is_none() && !is_type(v))
                    .map(|(_, v)| v)
            });
            (status, body)
        }
        "redirect" => (c.arg(0).and_then(status_of).or(Some(302)), None),
        "next" => {
            w.now()?.words.insert("next".to_owned());
            return Some(Val::Null);
        }
        name => {
            let status = status_named(name).filter(|_| !name.starts_with(char::is_uppercase))?;
            let body = c
                .named("body")
                .or_else(|| c.args.iter().find(|(n, _)| n.is_none()).map(|(_, v)| v));
            (Some(status), body)
        }
    };
    let now = w.now()?;
    now.status(status);
    if let Some(m) = &mime {
        now.mime(m);
    }
    match body {
        Some(v) if !matches!(v, Val::Null) => {
            let text = mime.as_deref().unwrap_or(TEXT) == JSON;
            w.send_value(vm, v, 200, text.then_some(JSON));
        }
        _ => now.send_nothing(200),
    }
    Some(Val::Null)
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn nested_paths_and_shared_handlers() {
        let api = java(&[(
            "src/main/kotlin/a/Main.kt",
            r#"
package a

import com.hexagontk.http.handlers.*
import com.hexagontk.http.model.*
import com.hexagontk.http.server.*
import com.hexagontk.http.server.netty.serve

val coats: PathHandler = path {
    get("/{id}") {
        val id = pathParameters["id"]
        if (id == null) notFound("missing") else ok("coat")
    }
    post { created(request.body) }
}

fun main() {
    serve {
        get("/hello") { ok("hi " + queryParameters["name"]) }
        path("/coats", coats)
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["GET /coats/{id}", "GET /hello", "POST /coats"]
        );
        assert_eq!(params(api.op("GET /hello")), ["query name string"]);
        assert_eq!(params(api.op("GET /coats/{id}")), ["path id string!"]);
        let codes: Vec<_> = api
            .op("GET /coats/{id}")
            .replies
            .iter()
            .map(|r| r.status)
            .collect();
        assert_eq!(codes, [Some(200), Some(404)]);
        assert_eq!(api.op("POST /coats").replies[0].status, Some(201));
    }
}
