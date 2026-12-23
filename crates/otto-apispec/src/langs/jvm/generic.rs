//! Routes of Java and Kotlin frameworks without a reader of their own: servlets,
//! the JDK's server, and whatever looks like a route.

use std::rc::Rc;

use super::{docs, Builds};
use crate::langs::oo::annotated::*;
use crate::langs::oo::common::verb;
use crate::langs::oo::eval::{Args, Frame, Val, Vm};
use crate::langs::oo::generic::{self, Calls, Habits};
use crate::langs::oo::handler::untold;
use crate::langs::oo::ir::*;
use crate::langs::oo::routes::{Origin, Route, Web};

const NAME: &str = "generic";

/// Frameworks that are read elsewhere. What they leave out is not a route.
const KNOWN: &[&str] = &[
    "com.hexagontk",
    "com.hexagonkt",
    "io.dropwizard",
    "io.helidon",
    "io.javalin",
    "io.jooby",
    "io.ktor",
    "io.micronaut",
    "io.quarkus",
    "io.vertx",
    "jakarta.ws.rs",
    "javax.ws.rs",
    "org.http4k",
    "org.jooby",
    "org.springframework",
    "play",
    "spark",
];

/// Libraries that send requests, or test the code that answers them.
const CLIENTS: &[&str] = &[
    "de.jensklingenberg.ktorfit",
    "feign",
    "io.gatling",
    "io.restassured",
    "java.net.http",
    "kong.unirest",
    "okhttp3",
    "org.apache.hc",
    "org.apache.http",
    "org.junit",
    "org.mockserver",
    "org.testng",
    "retrofit",
    "retrofit2",
    "com.github.tomakehurst",
    "org.wiremock",
];

const HABITS: Habits = Habits {
    known: KNOWN,
    clients: CLIENTS,
    taken: &[],
    path: str::to_owned,
    typed: |_, _, _| {},
    state: docs::state,
    extra,
};

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    servlets(w, vm, builds);
    let node = w.node(NAME, Origin::Made);
    generic::read(w, vm, node, &HABITS);
}

/// Calls that only these languages have.
fn extra(calls: &mut Calls<'_, '_, '_>, line: u32, c: &Call, prefix: &str) -> bool {
    match c.name.as_str() {
        "createContext" => {
            let path = c
                .arg(0)
                .and_then(|e| calls.text(e))
                .filter(|p| p.starts_with('/'));
            if let (Some(path), Some(handler)) = (path, c.arg(1)) {
                for m in compared(calls, handler) {
                    calls.add(line, (&m, &path), Some(handler), prefix);
                }
            }
            true
        }
        "addServlet" | "addServletWithMapping" | "ServletRegistrationBean" => {
            added_servlet(calls, c);
            true
        }
        _ => false,
    }
}

// ---- servlets ----

/// Paths of servlets: by annotation, by descriptor and by a call that adds one.
fn servlets(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    let node = w.node("servlet", Origin::Made);
    for class in vm.prog.annotated(&["WebServlet"]) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let Some(a) = anno(&class.annos, "WebServlet") else {
            continue;
        };
        let given = a.first_of(&["urlPatterns"]).or_else(|| a.value());
        match texts(vm, given, &scope) {
            Ok(patterns) => {
                for p in patterns {
                    servlet(w, vm, node, &class, &p);
                }
            }
            Err(line) => {
                let reason = "The path of this servlet is worked out at run time.";
                w.need(&class.file, line, &class.name, reason);
            }
        }
    }
    for (pattern, name) in builds.servlets() {
        if let Some(class) = vm.prog.class(&name).cloned() {
            servlet(w, vm, node, &class, &pattern);
        }
    }
}

fn servlet(w: &mut Web<'_>, vm: &Vm<'_>, node: usize, class: &Rc<Class>, pattern: &str) {
    if pattern.starts_with("*.") || pattern.is_empty() {
        let reason = "This servlet answers by file ending, not at one path.";
        w.need(
            &class.file,
            class.line,
            &format!("{} {pattern}", class.name),
            reason,
        );
        return;
    }
    let ty = Type::plain(&class.fq);
    let mut any = false;
    for name in [
        "doGet",
        "doPost",
        "doPut",
        "doDelete",
        "doPatch",
        "doHead",
        "doOptions",
        "service",
    ] {
        let Some((func, _)) = vm
            .prog
            .find_method(&ty, name, 2)
            .filter(|(f, _)| f.body.is_some())
        else {
            continue;
        };
        // `service` answers everything, unless it hands on to the others.
        if name == "service" && any {
            continue;
        }
        any = true;
        let Some(scope) = vm.prog.func_scope(&func) else {
            continue;
        };
        let args: Args = func
            .params
            .iter()
            .map(|p| {
                let ty = p.ty.as_ref().map(|t| vm.prog.resolve(t, &scope, &[]));
                (None, vm.instance(w, &ty.unwrap_or_default()))
            })
            .collect();
        let on = Val::Obj(vm.injected(class, ty.clone()));
        let (mut reading, _) = w.handle_method(vm, &func, on, args);
        reading.finish(Some(200));
        if reading.replies.is_empty() {
            reading.replies.push(untold(Some(200)));
        }
        let method = name.strip_prefix("do").and_then(verb).unwrap_or("ANY");
        let frame = Frame::new(scope, Vec::new());
        let mut op = w.op(node, method, pattern, &frame, func.line);
        op.handler = format!("{}.{name}", class.name);
        let route = Route {
            op,
            reading,
            class: class.fq.clone(),
            ..Route::default()
        };
        w.route(node, route);
    }
}

fn added_servlet(calls: &mut Calls<'_, '_, '_>, c: &Call) {
    let path = c
        .args
        .iter()
        .find_map(|a| calls.text(&a.value))
        .filter(|p| p.starts_with('/'));
    let class = c.args.iter().find_map(|a| {
        let mut out = None;
        visit_expr(&a.value, &mut |e| {
            let ty = match &*e.ex {
                Ex::New(n) => &n.ty,
                Ex::TypeOf(t) => t,
                _ => return,
            };
            if out.is_none() {
                out = calls.vm.prog.type_class(ty, &calls.scope);
            }
        });
        out
    });
    if let (Some(path), Some(class)) = (path, class) {
        let node = calls.w.node("servlet", Origin::Made);
        servlet(calls.w, calls.vm, node, &class, &path);
    }
}

/// The methods a handler of all of them compares the request's with.
fn compared(calls: &Calls<'_, '_, '_>, handler: &Expr) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut look = |e: &Expr| {
        let Some(text) = e.as_str() else { return };
        let is_verb = verb(&text).is_some_and(|v| v == text);
        if is_verb && !out.contains(&text) {
            out.push(text);
        }
    };
    visit_expr(handler, &mut look);
    let prog = calls.vm.prog;
    let class = match &*handler.ex {
        Ex::New(n) => prog.type_class(&n.ty, &calls.scope),
        _ => None,
    };
    let func = match &*handler.ex {
        Ex::Ref(_, name) => calls
            .scope
            .class
            .as_ref()
            .and_then(|c| c.method(name).cloned()),
        _ => None,
    };
    if let Some(class) = class {
        visit_class(&class, &mut look);
    }
    if let Some(func) = func {
        visit(func.body.as_deref().unwrap_or(&[]), &mut look);
    }
    if out.is_empty() {
        out.push("ANY".to_owned());
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn calls_tables_and_groups_of_an_unlisted_framework() {
        let api = java(&[(
            "src/main/kotlin/a/Main.kt",
            r#"
package a
import dev.somewhere.web.*

fun main() {
    val app = App()
    app.get("/ping") { "pong" }
    app.group("/v1") {
        post("/sails") { save(it) }
    }
    app.addRoute("DELETE", "/sails/{id}", ::drop)
    val cached = cache.get("/not") { 1 }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["DELETE /sails/{id}", "GET /ping", "POST /v1/sails"]
        );
        assert_eq!(api.op("GET /ping").framework, "generic");
        assert_eq!(body(api.op("POST /v1/sails")), "unknown");
        assert_eq!(statuses(api.op("GET /ping")), ["? ?"]);
    }

    #[test]
    fn annotations_of_an_unlisted_framework() {
        let api = java(&[(
            "src/main/java/a/Oars.java",
            r#"
package a;
import dev.somewhere.web.Controller;
import dev.somewhere.web.Get;
import dev.somewhere.web.Post;
import dev.somewhere.web.Body;

record Oar(int id) {}

@Controller("/oars")
public class Oars {
    @Get("/{id}") public Oar one(int id) { return new Oar(id); }
    @Post public Oar add(@Body Oar oar) { return oar; }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /oars/{id}", "POST /oars"]);
        assert_eq!(params(api.op("GET /oars/{id}")), ["path id integer!"]);
        assert_eq!(body(api.op("POST /oars")), "application/json Oar!");
    }

    #[test]
    fn servlets_and_the_jdk_server() {
        let api = java(&[(
            "src/main/java/a/Old.java",
            r#"
package a;
import com.sun.net.httpserver.*;
import jakarta.servlet.annotation.WebServlet;
import jakarta.servlet.http.*;

@WebServlet("/hulls")
class Hulls extends HttpServlet {
    protected void doGet(HttpServletRequest req, HttpServletResponse resp) {
        String size = req.getParameter("size");
        resp.setStatus(200);
        resp.setContentType("text/plain");
        resp.getWriter().write(size);
    }
}

class Main {
    public static void main(String[] args) throws Exception {
        HttpServer server = HttpServer.create();
        server.createContext("/masts", exchange -> {
            if ("PUT".equals(exchange.getRequestMethod())) { exchange.close(); }
        });
    }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /hulls", "PUT /masts"]);
        assert_eq!(params(api.op("GET /hulls")), ["query size string"]);
        assert_eq!(api.op("GET /hulls").framework, "servlet");
    }

    #[test]
    fn clients_are_not_routes() {
        let api = java(&[(
            "src/main/java/a/Github.java",
            r#"
package a;
import retrofit2.http.GET;
interface Github { @GET("/users/{id}") User user(String id); }
"#,
        )]);
        assert!(api.lines().is_empty());
    }
}
