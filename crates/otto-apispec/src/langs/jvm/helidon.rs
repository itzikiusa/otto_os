//! Helidon SE: `HttpRouting` with rules and services.

use serde_json::json;

use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{mime_named, Reading, BINARY, FORM, JSON};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{text, Dialect, Guard, Login, Origin, Web};
use crate::langs::oo::values::header_name;
use crate::model::Place;

const APP: &str = "helidon";
const REQ: &str = "helidon.request";
const RES: &str = "helidon.response";
/// 1 the path, 2 the query, 3 headers, 4 cookies, 5 a form.
const PART: &str = "helidon.part";
const CONTENT: &str = "helidon.content";

pub(crate) struct Helidon;

impl Dialect for Helidon {
    fn packages(&self) -> &[&str] {
        &[
            "io.helidon.webserver",
            "io.helidon.common.http",
            "io.helidon.http",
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
            "any",
            "route",
            "register",
            "routing",
            "addRouting",
            "builder",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        Some(match ty.name.as_str() {
            "HttpRouting.Builder"
            | "HttpRules"
            | "Routing.Builder"
            | "Routing.Rules"
            | "HttpRouting" => Val::Host(APP, w.node(APP, origin)),
            "ServerRequest" => Val::Host(REQ, 0),
            "ServerResponse" => Val::Host(RES, 0),
            _ => return None,
        })
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        let recv = c.recv?;
        if is_static(c, &["HttpRouting", "Routing"]) && c.name == "builder" {
            return Some(Val::Host(APP, w.node(APP, Origin::Made)));
        }
        match recv {
            Val::Host(APP, id) => app(w, vm, frame, c, *id),
            Val::Host(REQ, _) => request(w, c),
            Val::Host(RES, _) => response(w, vm, c),
            Val::Host(PART, id) => part(w, c, *id),
            Val::Host(CONTENT, _) => match c.name {
                "as" | "asOptional" => {
                    let ty = c.given_type()?;
                    if ty.simple() == "Parameters" {
                        let schema = json!({"type": "object", "properties": {}});
                        w.now()?.body(FORM, schema, c.name == "as");
                        return Some(Val::Host(PART, 5));
                    }
                    Some(w.typed_body(JSON, &ty, c.name == "as"))
                }
                _ => Some(w.raw_body()),
            },
            // `WebServer.builder().routing(Main::routing)`
            Val::Sym(_) if matches!(c.name, "routing" | "addRouting") => {
                if !frame.scope.unit.imports_from("io.helidon") {
                    return None;
                }
                for (_, v) in c.args {
                    if v.is_fn() {
                        let node = w.node(APP, Origin::Made);
                        vm.invoke(w, v, vec![(None, Val::Host(APP, node))]);
                    }
                }
                Some(recv.clone())
            }
            _ => None,
        }
    }
}

/// Helidon's `{+rest}` and `/[optional]` as paths the core knows.
fn templates(path: &str) -> Vec<String> {
    let path = path.replace("{+", "{");
    let mut depth = 0;
    let mut open = None;
    for (i, c) in path.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '[' if depth == 0 && open.is_none() => open = Some(i),
            _ => {}
        }
    }
    match open.zip(path.rfind(']')) {
        Some((a, b)) if a < b => {
            let without = format!("{}{}", &path[..a], &path[b + 1..]);
            let with = format!("{}{}{}", &path[..a], &path[a + 1..b], &path[b + 1..]);
            vec![without, with]
        }
        _ => vec![path],
    }
}

/// The path given as the first argument, taken out of the list: as text or as
/// `PathMatchers.exact("/x")`. `Err` when it is there but not known.
fn first_path(args: &mut Vec<Val>) -> Result<Option<String>, ()> {
    let path = match args.first() {
        Some(Val::Str(s)) => s.clone(),
        Some(Val::Sym(s)) if matches!(&s.recv, Some(Val::Sym(r)) if r.name == "PathMatchers") => {
            match s.args.first() {
                Some((_, Val::Str(p))) if s.name == "prefix" => format!("{p}/*"),
                Some((_, Val::Str(p))) => p.clone(),
                _ => return Err(()),
            }
        }
        // A handler or service comes after it.
        Some(v) if args.len() > 1 && !v.is_fn() && secured(v).is_none() => match v {
            Val::Obj(_) | Val::Host(..) => return Ok(None),
            _ => return Err(()),
        },
        _ => return Ok(None),
    };
    args.remove(0);
    Ok(Some(path))
}

fn app(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let mut args: Vec<Val> = c.args.iter().flat_map(|(_, v)| v.items()).collect();
    match c.name {
        "register" => {
            let prefix = match first_path(&mut args) {
                Ok(path) => Some(path.unwrap_or_default()),
                Err(()) => {
                    args.remove(0);
                    path_arg(w, frame, c, None)
                }
            };
            for service in args {
                let child = w.below(id, prefix.clone());
                add_service(w, vm, frame, c, &service, child);
            }
            return me;
        }
        "error" => {
            if let Some(ty) = c.given_type() {
                let mut given = vec![(None, Val::Host(REQ, 0)), (None, Val::Host(RES, 0))];
                given.push((None, Val::Typed(ty.clone())));
                let (mut reading, _) = w.handle(vm, c.last()?, None, given);
                reading.finish(Some(200));
                w.catcher(&ty.name, reading.replies);
            }
            return me;
        }
        "build" | "addFilter" | "security" | "addFeature" | "routing" | "beforeRouting"
        | "afterStop" | "update" => return me,
        _ => {}
    }
    let method = match c.name {
        "any" => "ANY".to_owned(),
        "route" => match args.first().and_then(method_of) {
            Some(m) => {
                args.remove(0);
                m
            }
            None => {
                let file = frame.file();
                w.need(
                    &file,
                    c.line,
                    "route(...)",
                    "This route is put together at run time.",
                );
                return me;
            }
        },
        name => verb(name)?.to_owned(),
    };
    let Ok(path) = first_path(&mut args) else {
        path_arg(w, frame, c, None);
        return me;
    };
    let whole = path.is_none();
    let path = path.unwrap_or_default();
    let mut login = None;
    let mut all = Reading::new();
    let mut last = Val::Unknown;
    for handler in &args {
        if let Some(own) = secured(handler) {
            login = Some(own);
            continue;
        }
        let given = vec![(None, Val::Host(REQ, 0)), (None, Val::Host(RES, 0))];
        let (mut reading, _) = w.handle(vm, handler, None, given);
        if !reading.words.contains("next") {
            reading.finish(Some(200));
        } else if whole && c.name == "any" {
            // Without a path it stands before all that follows.
            let guard = Guard::read(reading, None);
            if guard.matters() {
                w.guard(id, guard);
            }
            continue;
        }
        all.absorb(&reading);
        all.take_request(&reading);
        last = handler.clone();
    }
    if c.name == "any" && whole && matches!(last, Val::Unknown) {
        if let Some(login) = login {
            w.guard(id, Guard::login(login));
        }
        return me;
    }
    let spot = Spot {
        frame,
        node: id,
        line: c.line,
    };
    for path in templates(&path) {
        register(w, spot, (&method, &path), &last, all.copy(), login.clone());
    }
    me
}

/// `SecurityFeature.authenticated()`, `.rolesAllowed("admin")`.
fn secured(handler: &Val) -> Option<Login> {
    match handler {
        Val::Sym(s) if s.is_call => match s.name.as_str() {
            "authenticated" | "rolesAllowed" | "authenticate" | "authorize" => {
                Some(Login::Need(Vec::new()))
            }
            "allowAnonymous" => Some(Login::Open),
            _ => s.recv.as_ref().and_then(secured),
        },
        _ => None,
    }
}

/// Run a service's own routing with a router below a path.
fn add_service(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    service: &Val,
    child: usize,
) {
    let host = || vec![(None, Val::Host(APP, child))];
    let service = match service {
        // The one method of a service, written as a lambda.
        Val::Fn(f) if f.params().len() == 1 => {
            vm.invoke(w, service, host());
            return;
        }
        // A supplier or constructor reference gives the service.
        Val::Fn(_) | Val::Type(_) => vm.invoke(w, service, Vec::new()),
        other => other.clone(),
    };
    for one in service.each() {
        let ty = vm.type_of(&one).unwrap_or_default();
        let setup = ["routing", "update"]
            .iter()
            .find_map(|n| vm.prog.find_method(&ty, n, 1));
        match setup {
            Some((func, _)) => {
                let call = vm.method_value(&one, &func);
                vm.invoke(w, &call, host());
            }
            None if of_files(&one) => {
                let spot = Spot {
                    frame,
                    node: child,
                    line: c.line,
                };
                files(w, spot, "");
            }
            None if matches!(&one, Val::Sym(s) if s.name == "build") => {}
            None => {
                let file = frame.file();
                let reason = "The routes of this service are not in the code that was read.";
                w.need(&file, c.line, "register(...)", reason);
            }
        }
    }
}

/// `StaticContentFeature.createService(...)`, `StaticContentService.builder(...)`.
fn of_files(val: &Val) -> bool {
    match val {
        Val::Sym(s) => s.name.contains("StaticContent") || s.recv.as_ref().is_some_and(of_files),
        _ => false,
    }
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    Some(match c.name {
        "path" => Val::Host(PART, 1),
        "query" | "queryParams" => Val::Host(PART, 2),
        "headers" => Val::Host(PART, 3),
        "content" => Val::Host(CONTENT, 0),
        "next" => {
            w.now()?.words.insert("next".to_owned());
            Val::Null
        }
        _ => return None,
    })
}

fn part(w: &mut Web<'_>, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let first = c.arg(0);
    let list = list_of_text();
    Some(match c.name {
        "pathParameters" => Val::Host(PART, 1),
        "cookies" if id == 3 => Val::Host(PART, 4),
        "get" | "first" | "all" if id == 5 => w.form_value(first, None),
        "get" | "first" | "param" | "value" | "all" if first.is_some() => {
            let place = match id {
                1 => Place::Path,
                2 => Place::Query,
                4 => Place::Cookie,
                _ => Place::Header,
            };
            let ty = (c.name == "all").then_some(&list);
            w.value(place, first, ty, c.name == "get" && id == 2)
        }
        "contentType" | "acceptedTypes" => Val::Unknown,
        _ => return None,
    })
}

fn response(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let me = Some(Val::Host(RES, 0));
    match c.name {
        "status" => w.now()?.status_from(c.arg(0)),
        "header" => {
            let is_type = c
                .arg(0)
                .and_then(header_name)
                .is_some_and(|n| n.eq_ignore_ascii_case("content-type"));
            let mime = c.arg(1).and_then(Val::word).and_then(|m| mime_named(&m));
            if let Some(m) = mime.filter(|_| is_type) {
                w.now()?.mime(&m);
            }
        }
        "headers" => {}
        "contentType" => {
            if let Some(m) = c.arg(0).and_then(Val::word).and_then(|m| mime_named(&m)) {
                w.now()?.mime(&m);
            }
        }
        "send" => match c.arg(0) {
            Some(Val::Typed(t)) if t.simple() == "[]" => {
                let schema = json!({"type": "string", "format": "binary"});
                w.now()?.send(200, BINARY, schema);
            }
            Some(v) => w.send_value(vm, v, 200, None),
            None => w.now()?.send_nothing(200),
        },
        "outputStream" => w.now()?.send(200, BINARY, text()),
        "next" => {
            w.now()?.words.insert("next".to_owned());
        }
        _ => return None,
    }
    me
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn optional_parts_give_both_paths() {
        assert_eq!(templates("/a/[b]"), ["/a/", "/a/b"]);
        assert_eq!(templates("/x/{+rest}"), ["/x/{rest}"]);
    }

    #[test]
    fn services_registered_below_a_path() {
        let api = java(&[(
            "src/main/java/a/Main.java",
            r#"
package a;
import io.helidon.http.Status;
import io.helidon.webserver.WebServer;
import io.helidon.webserver.http.*;

public class Main {
    public static void main(String[] args) {
        WebServer.builder().port(8080).routing(Main::routing).build().start();
    }
    static void routing(HttpRouting.Builder routing) {
        routing.register("/greet", new GreetService())
               .get("/health", (req, res) -> res.send("up"));
    }
}

class GreetService implements HttpService {
    record Greeting(String text) {}
    @Override
    public void routing(HttpRules rules) {
        rules.get("/", this::all)
             .get("/{name}", this::one)
             .put("/greeting", SecurityFeature.rolesAllowed("admin"), this::update);
    }
    private void all(ServerRequest req, ServerResponse res) {
        req.query().first("lang");
        res.send(new Greeting("x"));
    }
    private void one(ServerRequest req, ServerResponse res) {
        String name = req.path().pathParameters().get("name");
        if (name.isBlank()) {
            res.status(Status.NOT_FOUND_404).send();
            return;
        }
        res.send(new Greeting(name));
    }
    private void update(ServerRequest req, ServerResponse res) {
        Greeting g = req.content().as(Greeting.class);
        res.status(Status.NO_CONTENT_204).send();
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /greet",
                "GET /greet/{name}",
                "GET /health",
                "PUT /greet/greeting"
            ]
        );
        assert_eq!(params(api.op("GET /greet")), ["query lang string"]);
        assert_eq!(
            statuses(api.op("GET /greet/{name}")),
            ["200 application/json Greeting", "404"]
        );
        let put = api.op("PUT /greet/greeting");
        assert_eq!(body(put), "application/json Greeting!");
        assert_eq!(statuses(put), ["204"]);
        assert_eq!(auth(put), "unknown");
    }
}
