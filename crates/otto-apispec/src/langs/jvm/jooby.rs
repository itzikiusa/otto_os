//! Jooby and Kooby: script routes, mounted applications and MVC classes.

use std::rc::Rc;

use super::mvc;
use crate::langs::oo::answers::{answers, response, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Frame, Target, Val, Vm};
use crate::langs::oo::handler::{mime_named, FORM, HTML, JSON, TEXT};
use crate::langs::oo::ir::{Class, Type};
use crate::langs::oo::routes::{text, Dialect, Guard, Origin, Web};
use crate::langs::oo::schema::is_simple;
use crate::langs::oo::status::status_of;
use crate::model::Place;

const APP: &str = "jooby";
const CTX: &str = "jooby.ctx";
const PARENTS: &[&str] = &["Jooby", "Kooby"];
/// Where the router of an application object is kept.
const OWN: &str = "#jooby";

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: Some(200),
    absent: Some(404),
};

pub(crate) struct Jooby;

/// The router of the application object among the receivers.
fn own_node(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame) -> Option<usize> {
    for v in frame.this.iter().rev() {
        match v {
            Val::Host(APP, id) => return Some(*id),
            Val::Host(..) => return None,
            _ => {}
        }
        if let Some(id) = node_of(w, vm, v) {
            return Some(id);
        }
    }
    None
}

fn node_of(w: &mut Web<'_>, vm: &Vm<'_>, val: &Val) -> Option<usize> {
    let Val::Obj(o) = val else {
        return host_id(Some(val), APP);
    };
    if let Some(Val::Host(APP, id)) = o.fields.borrow().get(OWN) {
        return Some(*id);
    }
    vm.prog.ancestor(&o.class, PARENTS)?;
    let id = w.node(APP, Origin::Made);
    o.fields
        .borrow_mut()
        .insert(OWN.to_owned(), Val::Host(APP, id));
    Some(id)
}

impl Dialect for Jooby {
    fn packages(&self) -> &[&str] {
        &["io.jooby", "org.jooby"]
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
            "routes",
            "mount",
            "install",
            "mvc",
            "use",
            "runApp",
            "route",
            "coroutine",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, injected: bool) -> Option<Val> {
        let origin = if injected {
            Origin::Injected
        } else {
            Origin::Orphan
        };
        PARENTS
            .contains(&ty.simple())
            .then(|| Val::Host(APP, w.node(APP, origin)))
    }

    fn create(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        ty: &Type,
        _args: &Args,
        _line: u32,
    ) -> Option<Val> {
        PARENTS
            .contains(&ty.simple())
            .then(|| Val::Host(APP, w.node(APP, Origin::Made)))
    }

    fn starts(&self, w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> bool {
        if vm.prog.ancestor(class, PARENTS).is_none() {
            return false;
        }
        vm.make(w, class);
        true
    }

    fn based(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, parent: &Type, args: &Args) {
        // `class App : Kooby({ get("/") { } })`
        if !PARENTS.contains(&parent.simple()) {
            return;
        }
        let Some(this) = frame.this.first() else {
            return;
        };
        let Some(id) = node_of(w, vm, this) else {
            return;
        };
        for (_, v) in args.iter().filter(|(_, v)| v.is_fn()) {
            vm.invoke_on(w, v, Val::Host(APP, id), Vec::new());
        }
    }

    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Host(CTX, _), "ctx") => Some(recv.clone()),
            _ => None,
        }
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        frame: &Frame,
        to: &Target,
        val: &Val,
        line: u32,
    ) -> bool {
        let Target::Member(on, name) = to else {
            return false;
        };
        match (on, name.as_str()) {
            (Val::Host(CTX, _), "responseCode") => {
                if let Some(now) = w.now() {
                    now.status_from(Some(val));
                }
                true
            }
            (Val::Host(CTX, _), "responseType") => {
                if let (Some(m), Some(now)) = (val.word().and_then(|m| mime_named(&m)), w.now()) {
                    now.mime(&m);
                }
                true
            }
            (_, "contextPath") => match (own_node(w, vm, frame), val) {
                (Some(id), Val::Str(path)) => {
                    w.nodes[id].prefix.clone_from(path);
                    true
                }
                (Some(_), _) => {
                    w.open_front(&frame.file(), line, "contextPath");
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        let old = c.name == "run" && frame.scope.unit.imports_from("org.jooby");
        if (old || matches!(c.name, "runApp" | "createApp")) && c.args.len() > 1 {
            return run_app(w, vm, c);
        }
        if let Some(Val::Host(CTX, _)) = c.recv {
            return context(w, vm, c);
        }
        let id = match c.recv {
            Some(v) => node_of(w, vm, v)?,
            None => own_node(w, vm, frame)?,
        };
        app(w, vm, frame, c, id)
    }
}

/// `runApp(args, App::new)`, `runApp(args) { get("/") { } }`.
fn run_app(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    for (_, v) in c.args {
        match v {
            Val::Type(_) => {
                vm.invoke(w, v, Vec::new());
            }
            Val::Fn(_) => {
                let on = Val::Host(APP, w.node(APP, Origin::Made));
                let args = vec![(None, on.clone())];
                vm.invoke_on(w, v, on, args);
            }
            _ => {}
        }
    }
    Some(Val::Null)
}

fn app(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, id: usize) -> Option<Val> {
    let me = Some(Val::Host(APP, id));
    let block = c.last().filter(|v| v.is_fn()).cloned();
    let spot = Spot {
        frame,
        node: id,
        line: c.line,
    };
    match c.name {
        "path" => {
            let prefix = path_arg(w, frame, c, c.arg(0));
            let child = w.below(id, prefix);
            inside(w, vm, frame, &block?, child);
        }
        // What is set up inside, such as `before`, only holds for its routes.
        "routes" | "coroutine" => {
            let child = w.below(id, Some(String::new()));
            inside(w, vm, frame, &block?, child);
        }
        // Jooby 1: `use(Orders.class)` takes a class with annotated methods.
        "use" if c.args.len() == 1 && resource(vm, c.arg(0)).is_some() => {
            mvc::add_class(w, vm, &resource(vm, c.arg(0))?, id);
        }
        "mount" | "use" | "install" => mount(w, vm, c, id),
        // `require<Orders>()`, `require(Orders.class)`
        "require" => {
            let ty = c.given_type()?;
            return vm
                .prog
                .class(&ty.name)
                .is_some()
                .then(|| vm.instance(w, &ty));
        }
        // A function of the program with this name says what to add.
        "mvc" if c.args.is_empty() => return None,
        "mvc" => {
            for v in c.args.iter().flat_map(|(_, v)| v.items()) {
                let ty = match &v {
                    Val::Type(t) | Val::Typed(t) => t.clone(),
                    Val::Obj(o) => o.ty.clone(),
                    // `mvc(OrderController_())`: generated from the class.
                    Val::Sym(s) => Type::plain(s.name.trim_end_matches('_')),
                    _ => continue,
                };
                let class = vm
                    .prog
                    .class(&ty.name)
                    .cloned()
                    .or_else(|| vm.prog.type_class(&ty, &frame.scope));
                match class {
                    Some(class) => mvc::add_class(w, vm, &class, id),
                    None => {
                        let file = frame.file();
                        w.need(
                            &file,
                            c.line,
                            "mvc(...)",
                            "The class of these routes was not found.",
                        );
                    }
                }
            }
        }
        "setContextPath" => match c.arg(0) {
            Some(Val::Str(path)) => w.nodes[id].prefix.clone_from(path),
            _ => w.open_front(&frame.file(), c.line, c.name),
        },
        "before" => {
            let (reading, _) = w.handle(vm, &block?, on(frame), vec![(None, Val::Host(CTX, 0))]);
            let guard = Guard::read(reading, None);
            if guard.matters() {
                w.guard(id, guard);
            }
        }
        "assets" => {
            if let Some(path) = path_arg(w, frame, c, c.arg(0)) {
                files(w, spot, &path);
            }
        }
        "ws" => w.note("WebSocket endpoints are not listed as operations."),
        "sse" => {
            let path = path_arg(w, frame, c, c.arg(0))?;
            let mut reading = crate::langs::oo::handler::Reading::new();
            reading.send(200, "text/event-stream", text());
            register(w, spot, ("GET", &path), &Val::Unknown, reading, None);
        }
        "error" => {
            if let Some(ty) = c.given_type() {
                let args = vec![
                    (None, Val::Host(CTX, 0)),
                    (None, Val::Typed(ty.clone())),
                    (None, Val::Unknown),
                ];
                let (mut reading, _) = w.handle(vm, &block?, on(frame), args);
                reading.finish(None);
                w.catcher(&ty.name, reading.replies);
            }
        }
        name => {
            // `route("GET", "/x") { }`
            let (method, at) = match name {
                "route" => (c.arg(0).and_then(method_of)?, 1),
                name => (verb(name)?.to_owned(), 0),
            };
            let handler = c.args.iter().skip(at + 1).map(|(_, v)| v).next()?;
            let Some(path) = path_arg(w, frame, c, c.arg(at)) else {
                return me;
            };
            let args = vec![(None, Val::Host(CTX, 0))];
            let (mut reading, val) = w.handle(vm, handler, on(frame), args);
            for v in val.each() {
                if matches!(v, Val::Host(CTX | APP, _))
                    || (matches!(v, Val::Null) && reading.all_sent())
                {
                    continue;
                }
                if response(&w.schemas, vm, &v).is_some() {
                    // `StatusCode.NO_CONTENT` as the result.
                    for reply in answers(&w.schemas, vm, &v, STYLE) {
                        reading.answer(reply);
                    }
                } else if let Some(s) = status_of(&v).filter(|_| matches!(v, Val::Sym(_))) {
                    reading.reply(Some(s), None, None);
                    reading.stop();
                } else if !matches!(v, Val::Null) {
                    w.reads.push(reading);
                    w.send_value(vm, &v, 200, None);
                    reading = w.reads.pop().unwrap_or_default();
                }
            }
            reading.finish(Some(200));
            register(w, spot, (&method, &path), handler, reading, None);
        }
    }
    me
}

/// The class with annotated methods that a value names.
fn resource(vm: &Vm<'_>, val: Option<&Val>) -> Option<Rc<Class>> {
    let ty = match val? {
        Val::Type(t) | Val::Typed(t) => t,
        Val::Obj(o) => &o.ty,
        _ => return None,
    };
    let class = vm.prog.class(&ty.name)?;
    let plain = vm.prog.ancestor(class, PARENTS).is_none();
    (plain && mvc::has_routes(class)).then(|| Rc::clone(class))
}

fn on(frame: &Frame) -> Option<Val> {
    receiver(frame, Val::Host(CTX, 0))
}

fn inside(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, block: &Val, node: usize) {
    match receiver(frame, Val::Host(APP, node)) {
        Some(on) => {
            vm.invoke_on(w, block, on, Vec::new());
        }
        None => {
            // Java calls `get(...)` on the object around the lambda.
            let object = frame.this.iter().rev().find(|v| matches!(v, Val::Obj(_)));
            let held = match object {
                Some(Val::Obj(o)) => o
                    .fields
                    .borrow_mut()
                    .insert(OWN.to_owned(), Val::Host(APP, node)),
                _ => None,
            };
            let direct = frame.this.iter().any(|v| matches!(v, Val::Host(APP, _)));
            if direct || object.is_none() {
                vm.invoke_on(w, block, Val::Host(APP, node), Vec::new());
            } else {
                vm.invoke(w, block, Vec::new());
            }
            if let (Some(Val::Obj(o)), Some(held)) = (object, held) {
                o.fields.borrow_mut().insert(OWN.to_owned(), held);
            }
        }
    }
}

fn mount(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, id: usize) {
    let prefix = match c.arg(0) {
        Some(Val::Str(s)) => Some(s.clone()),
        // `mount(app)`, and one with a condition in front.
        Some(Val::Fn(_)) => Some(String::new()),
        _ if c.args.len() < 2 => Some(String::new()),
        _ => None,
    };
    let Some(what) = c.last() else { return };
    // `install(::OrdersApp)`, `install(OrdersApp::new)`
    let what = match what {
        Val::Fn(_) | Val::Type(_) => vm.invoke(w, what, Vec::new()),
        other => other.clone(),
    };
    for v in what.items() {
        if let Some(child) = node_of(w, vm, &v) {
            w.mount(child, id, prefix.clone(), Vec::new());
        } else if let Val::Obj(o) = &v {
            // An extension that adds routes to the application it gets.
            if let Some((func, _)) = vm.prog.find_method(&o.ty, "install", 1) {
                let call = vm.method_value(&v, &func);
                vm.invoke(w, &call, vec![(None, Val::Host(APP, id))]);
            }
        }
    }
}

fn context(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    let ty = c.given_type();
    let me = Some(Val::Host(CTX, 0));
    let named = matches!(first, Some(Val::Str(_)));
    Some(match c.name {
        "path" | "pathString" if named => w.value(Place::Path, first, None, true),
        "query" if named => w.value(Place::Query, first, None, false),
        "header" if named => w.value(Place::Header, first, None, false),
        "cookie" if named => w.value(Place::Cookie, first, None, false),
        "path" | "query" => {
            // The whole path or query as one object.
            let ty = ty?;
            let place = if c.name == "path" {
                Place::Path
            } else {
                Place::Query
            };
            spread(w, vm, &ty, place);
            Val::Typed(ty)
        }
        "form" if named => w.form_value(first, None),
        "form" => match ty {
            Some(ty) => w.typed_body(FORM, &ty, true),
            None => Val::Unknown,
        },
        "file" | "files" => {
            let files = w.uploads();
            w.upload(first);
            files
        }
        "body" => match ty {
            Some(ty) => w.typed_body(JSON, &ty, true),
            None => w.raw_body(),
        },
        "setResponseCode" => {
            w.now()?.status_from(first);
            return me;
        }
        "setResponseType" | "setDefaultResponseType" => {
            if let Some(m) = first.and_then(Val::word).and_then(|m| mime_named(&m)) {
                w.now()?.mime(&m);
            }
            return me;
        }
        "send" => {
            match first {
                Some(v @ Val::Sym(_)) if status_of(v).is_some() => {
                    let status = status_of(v);
                    let now = w.now()?;
                    now.status(status);
                    now.send_nothing(200);
                }
                Some(v) => w.send_value(vm, v, 200, None),
                None => w.now()?.send_nothing(200),
            }
            return me;
        }
        "render" => {
            w.send_value(vm, first?, 200, Some(JSON));
            return me;
        }
        "sendRedirect" => {
            let status = first.and_then(status_of).unwrap_or(302);
            let now = w.now()?;
            now.status(Some(status));
            now.send_nothing(status);
            return me;
        }
        "sendError" => {
            let list = w.throw_of(vm, first?);
            let now = w.now()?;
            for throw in list {
                now.thrown(throw);
            }
            return me;
        }
        "setResponseHeader" | "setResponseCookie" | "setResponseLength" => return me,
        "responseWriter" | "responseStream" => {
            w.now()?.send(200, HTML, text());
            Val::Unknown
        }
        _ => return None,
    })
}

/// The properties of an object read from the path or the query as parameters.
pub(crate) fn spread(w: &mut Web<'_>, vm: &Vm<'_>, ty: &Type, place: Place) {
    for (class, at) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let bound = crate::langs::oo::program::Program::bind(&class, &at);
        for field in class.fields.iter().filter(|f| !f.is("static")) {
            let Some(of) = &field.ty else { continue };
            let of = vm.prog.resolve(of, &scope, &bound);
            if !is_simple(vm.prog, &of) {
                continue;
            }
            let schema = w.schemas.of(&of);
            let needed = field.param && !field.optional && !of.nullable;
            if let Some(now) = w.now() {
                now.param(place, &field.name, schema, needed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn kooby_routes_and_mounted_applications() {
        let api = java(&[(
            "src/main/kotlin/a/App.kt",
            r#"
package a

import io.jooby.kt.Kooby
import io.jooby.kt.runApp
import io.jooby.StatusCode

data class Book(val isbn: String, val title: String)

class BooksApp : Kooby({
    get("/{isbn}") {
        val isbn = ctx.path("isbn").value()
        Book(isbn, "x")
    }
    post("/") {
        val book = ctx.body<Book>()
        ctx.responseCode = StatusCode.CREATED
        book
    }
})

fun main(args: Array<String>) {
    runApp(args) {
        path("/api") {
            mount("/books", BooksApp())
        }
        get("/search") { ctx.query("q").toOptional(); "found" }
    }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["GET /api/books/{isbn}", "GET /search", "POST /api/books"]
        );
        let post = api.op("POST /api/books");
        assert_eq!(body(post), "application/json Book!");
        assert_eq!(statuses(post), ["201 application/json Book"]);
        assert_eq!(params(api.op("GET /search")), ["query q string"]);
    }

    #[test]
    fn java_applications_with_initializer_blocks() {
        let api = java(&[(
            "src/main/java/a/App.java",
            r#"
package a;
import io.jooby.Jooby;

public class App extends Jooby {
    {
        path("/v1", () -> {
            get("/items/{id}", ctx -> ctx.path("id").intValue());
            delete("/items/{id}", ctx -> ctx.send(StatusCode.NO_CONTENT));
        });
    }
    public static void main(String[] args) {
        runApp(args, App::new);
    }
}
"#,
        )]);
        assert_eq!(api.lines(), ["DELETE /v1/items/{id}", "GET /v1/items/{id}"]);
        assert_eq!(params(api.op("GET /v1/items/{id}")), ["path id integer!"]);
        assert_eq!(statuses(api.op("DELETE /v1/items/{id}")), ["204"]);
    }
}
