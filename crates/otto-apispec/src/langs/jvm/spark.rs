//! Spark: static calls, `Service` instances and `path` groups.

use super::servlet;
use crate::langs::oo::answers::{body_schema, written_json};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{mime_named, Reading, BINARY, HTML, JSON};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{text, Dialect, Guard, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::model::Place;

const APP: &str = "spark";
const REQ: &str = "spark.request";
const RES: &str = "spark.response";
/// `redirect` of a service.
const MOVED: &str = "spark.redirect";

pub(crate) struct Spark;

impl Dialect for Spark {
    fn packages(&self) -> &[&str] {
        &["spark", "spark.kotlin"]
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
            "path",
            "before",
            "ignite",
            "exception",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        match ty.name.as_str() {
            "Service" | "spark.Service" | "Http" => Some(Val::Host(APP, w.node(APP, origin))),
            "spark.Request" => Some(Val::Host(REQ, 0)),
            "spark.Response" => Some(Val::Host(RES, 0)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(Val::Host(APP, id)) => app(w, vm, frame, c, *id),
            Some(Val::Host(MOVED, id)) => moved(w, frame, c, *id),
            Some(Val::Host(REQ, _)) => request(w, c),
            Some(Val::Host(RES, _)) => response(w, c),
            Some(_) if is_static(c, &["Service"]) && c.name == "ignite" => {
                Some(Val::Host(APP, w.node(APP, Origin::Made)))
            }
            recv => {
                let own = frame.scope.unit.imports_from("spark");
                let ours = own && recv.is_none() || own && is_static(c, &["Spark"]);
                if c.name == "ignite" && ours {
                    return Some(Val::Host(APP, w.node(APP, Origin::Made)));
                }
                let field = matches!(recv, Some(Val::Sym(s)) if !s.is_call && s.name == "redirect");
                let ours = ours || own && field;
                if !ours {
                    return None;
                }
                if c.name == "halt" {
                    return halt(w, vm, c);
                }
                // The static routes of a program share one server.
                let node = match w.scope.last() {
                    Some(node) => *node,
                    None => {
                        let known = (0..w.nodes.len()).find(|i| {
                            w.nodes[*i].framework == APP && w.nodes[*i].origin == Origin::Made
                        });
                        let node = known.unwrap_or_else(|| w.node(APP, Origin::Made));
                        w.scope.push(node);
                        let out = match field {
                            true => moved(w, frame, c, node),
                            false => app(w, vm, frame, c, node),
                        };
                        w.scope.pop();
                        return out;
                    }
                };
                match field {
                    true => moved(w, frame, c, node),
                    false => app(w, vm, frame, c, node),
                }
            }
        }
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        // The Kotlin form: `get("/x") { request.params("id") }`.
        match (recv, name) {
            (Val::Host(REQ, _), "request") => Some(recv.clone()),
            (Val::Host(REQ, _), "response") => Some(Val::Host(RES, 0)),
            (Val::Host(REQ, _), "queryParams") => Some(recv.clone()),
            (Val::Host(REQ, _), "body") => Some(w.raw_body()),
            (Val::Host(APP, id), "redirect") => Some(Val::Host(MOVED, *id)),
            _ => None,
        }
    }
}

fn halt(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let status = c.arg(0).and_then(status_of).unwrap_or(200);
    let body = c
        .args
        .iter()
        .map(|(_, v)| v)
        .find(|v| status_of(v).is_none());
    let schema = body.map(|b| body_schema(&w.schemas, vm, b));
    let now = w.now()?;
    match schema {
        Some((schema, mime)) => {
            let mime = if mime == JSON { HTML } else { &mime };
            now.reply(Some(status), Some(mime), Some(schema));
        }
        None => now.reply(Some(status), None, None),
    }
    // It throws, so nothing after it runs.
    now.stop();
    Some(Val::Null)
}

/// `redirect.get("/old", "/new")`
fn moved(w: &mut Web<'_>, frame: &Frame, c: &CallIn<'_>, node: usize) -> Option<Val> {
    let method = if c.name == "any" {
        "ANY"
    } else {
        verb(c.name)?
    };
    let path = path_arg(w, frame, c, c.arg(0))?;
    let status = c.arg(2).and_then(status_of).unwrap_or(302);
    let mut reading = Reading::new();
    reading.reply(Some(status), None, None);
    let line = c.line;
    let spot = Spot { frame, node, line };
    register(w, spot, (method, &path), &Val::Unknown, reading, None);
    Some(Val::Null)
}

fn app(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let given = || vec![(None, Val::Host(REQ, 0)), (None, Val::Host(RES, 0))];
    match c.name {
        "path" => {
            let prefix = path_arg(w, frame, c, c.arg(0));
            let child = w.below(id, prefix);
            w.scope.push(child);
            vm.invoke(w, c.last()?, Vec::new());
            w.scope.pop();
        }
        "before" => {
            let on = c.str(0).map(inside);
            for handler in c
                .args
                .iter()
                .map(|(_, v)| v)
                .filter(|v| !matches!(v, Val::Str(_)))
            {
                let (reading, _) = w.handle(vm, handler, None, given());
                let guard = Guard::read(reading, on.clone());
                if guard.matters() {
                    w.guard(id, guard);
                }
            }
        }
        "exception" => {
            let ty = type_arg(c)?;
            let mut args = vec![(None, Val::Typed(ty.clone()))];
            args.extend(given());
            let (mut reading, _) = w.handle(vm, c.last()?, None, args);
            reading.finish(Some(200));
            w.catcher(&ty.name, reading.replies);
        }
        name => {
            let method = verb(name)?;
            let path = path_arg(w, frame, c, c.arg(0));
            let handler = c
                .args
                .iter()
                .skip(1)
                .map(|(_, v)| v)
                .find(|v| !matches!(v, Val::Str(_)))?;
            let at = c
                .args
                .iter()
                .position(|(_, v)| !matches!(v, Val::Str(_)))
                .unwrap_or(1);
            let transformed = c.args.len() > at + 1;
            let (mut reading, val) =
                w.handle(vm, handler, receiver(frame, Val::Host(REQ, 0)), given());
            for v in val.each() {
                match &v {
                    Val::Null => continue,
                    Val::Str(s) if s.is_empty() => {
                        reading.send_nothing(200);
                        continue;
                    }
                    _ => {}
                }
                let (schema, mime) = body_schema(&w.schemas, vm, &v);
                if transformed || written_json(&v).is_some() {
                    reading.send(200, JSON, schema);
                } else if mime == BINARY {
                    reading.send(200, BINARY, schema);
                } else {
                    // Spark writes every other value as text and calls it HTML.
                    reading.send(200, HTML, text());
                }
            }
            reading.finish(Some(200));
            // The servlet looks in the query and in a form alike.
            if matches!(method, "POST" | "PUT" | "PATCH")
                && reading.bodies.is_empty()
                && !reading.body_unknown
            {
                for p in reading.params.clone() {
                    if p.place == Place::Query {
                        reading.form_field(&p.name, p.schema, false);
                    }
                }
            }
            if let Some(path) = path {
                let spot = Spot {
                    frame,
                    node: id,
                    line: c.line,
                };
                register(w, spot, (method, &path), handler, reading, None);
            }
        }
    }
    me
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    Some(match c.name {
        "params" => {
            let name = c.str(0).map(|s| Val::str(s.trim_start_matches(':')));
            w.value(Place::Path, name.as_ref(), None, true)
        }
        "queryParams" | "queryParamOrDefault" | "queryParamsSafe" if first.is_some() => {
            w.value(Place::Query, first, None, false)
        }
        "queryParamsValues" => w.value(Place::Query, first, Some(&list_of_text()), false),
        "queryMap" if first.is_some() => w.value(Place::Query, first, None, false),
        "headers" if first.is_some() => w.value(Place::Header, first, None, false),
        "cookie" => w.value(Place::Cookie, first, None, false),
        "body" | "bodyAsBytes" => w.raw_body(),
        "raw" => Val::Host(servlet::REQUEST, 0),
        "session" => {
            servlet::session_read(w);
            Val::Unknown
        }
        _ => return None,
    })
}

fn response(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0)?;
    match c.name {
        "status" => w.now()?.status_from(c.arg(0)),
        "type" => {
            if let Some(m) = first.word().and_then(|m| mime_named(&m)) {
                w.now()?.mime(&m);
            }
        }
        "redirect" => {
            let status = c.arg(1).and_then(status_of).unwrap_or(302);
            let now = w.now()?;
            now.status(Some(status));
            now.send_nothing(status);
        }
        "body" => w.now()?.send(200, HTML, text()),
        "header" | "cookie" | "removeCookie" => {}
        _ => return None,
    }
    Some(Val::Null)
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn static_routes_groups_and_transformers() {
        let api = java(&[(
            "src/main/java/a/Main.java",
            r#"
package a;
import static spark.Spark.*;
import com.google.gson.Gson;

public class Main {
    static class Pet { public long id; public String name; }
    public static void main(String[] args) {
        Gson gson = new Gson();
        path("/api", () -> {
            before("/*", (req, res) -> {
                if (req.headers("X-Api-Key") == null) halt(401);
            });
            path("/pets", () -> {
                get("", (req, res) -> new Pet(), gson::toJson);
                get("/:id", (req, res) -> {
                    long id = Long.parseLong(req.params(":id"));
                    res.type("application/json");
                    return gson.toJson(new Pet());
                });
                post("", "application/json", (req, res) -> {
                    Pet pet = gson.fromJson(req.body(), Pet.class);
                    res.status(201);
                    return "";
                });
            });
        });
        get("/hello", (req, res) -> "Hello " + req.queryParams("name"));
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /api/pets",
                "GET /api/pets/{id}",
                "GET /hello",
                "POST /api/pets"
            ]
        );
        let one = api.op("GET /api/pets/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(statuses(one), ["200 application/json Pet", "401"]);
        assert_eq!(auth(one), "header X-Api-Key");
        let post = api.op("POST /api/pets");
        assert_eq!(body(post), "application/json Pet!");
        assert_eq!(auth(api.op("GET /hello")), "none");
        assert_eq!(params(api.op("GET /hello")), ["query name string"]);
    }
}
