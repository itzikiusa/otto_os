//! Play: the `conf/routes` file and routers written with `RoutingDsl`.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{json, Value};

use super::docs;
use super::sird;
use crate::langs::oo::annotated::{class_arg, login_of, Action};
use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{add_reply, untold, with_body, Reading, FORM, HTML, JSON, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::room::{at, spent};
use crate::langs::oo::routes::{join, text, Dialect, Kept, Login, Origin, Route, Web};
use crate::langs::oo::schema::unwrap;
use crate::model::{unknown_schema, Op, Place, Reply, Scheme};

const NAME: &str = "play";
const DSL: &str = "play.dsl";
const ROUTE: &str = "play.route";
const REQ: &str = "play.request";
const BODY: &str = "play.body";
const FORMS: &str = "play.form";

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: None,
    absent: Some(404),
};

pub(crate) fn base(prog: &Program, file: &str) -> Option<String> {
    prog.config
        .first(file, &["play.http.context", "application.context"])
}

// ---- the routes file ----

/// One argument of the action named in a routes file.
#[derive(Debug, Clone, PartialEq)]
struct Given {
    name: String,
    ty: String,
    fixed: bool,
    default: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Line {
    Route {
        method: String,
        path: String,
        action: String,
        args: Vec<Given>,
    },
    Include {
        prefix: String,
        router: String,
    },
}

/// Split at a character outside of brackets and quotes.
fn split(text: &str, at: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '(' | '[' if !quoted => depth += 1,
            ')' | ']' if !quoted => depth -= 1,
            _ => {}
        }
        if c == at && depth == 0 && !quoted {
            out.push(String::new());
        } else if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

fn arguments(text: &str) -> Vec<Given> {
    split(text, ',')
        .iter()
        .map(|part| {
            let part = part.trim();
            let (head, default) = match part.split_once("?=") {
                Some((h, d)) => (h.trim(), Some(d.trim().trim_matches('"').to_owned())),
                None => (part, None),
            };
            let (head, fixed) = match head.split_once('=') {
                Some((h, _)) if default.is_none() => (h.trim(), true),
                _ => (head, false),
            };
            let (name, ty) = head.split_once(':').unwrap_or((head, "String"));
            Given {
                name: name.trim().trim_matches('`').to_owned(),
                ty: ty.trim().to_owned(),
                fixed,
                default,
            }
        })
        .collect()
}

/// A path of a routes file as the core writes it: `$id<[0-9]+>` is a parameter
/// with a pattern, `*file` takes the rest.
fn template(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let Some(open) = tail.find('<') else {
            out.push_str(&rest[at..]);
            return out;
        };
        let mut depth = 0;
        let close = tail[open..].char_indices().find_map(|(i, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(open + i)
        });
        let Some(close) = close else { break };
        out.push_str(&format!("{{{}}}", &tail[..open]));
        rest = &tail[close + 1..];
    }
    out.push_str(rest);
    out
}

/// The lines of a routes file that mean something, with their numbers.
fn parse(text: &str) -> Vec<(u32, Line)> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(['#', '+']) {
            continue;
        }
        let number = u32::try_from(i + 1).unwrap_or(u32::MAX);
        let Some((first, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Some((path, call)) = rest.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let call = call.split(" #").next().unwrap_or(call).trim();
        if first == "->" {
            out.push((
                number,
                Line::Include {
                    prefix: path.to_owned(),
                    router: call.to_owned(),
                },
            ));
            continue;
        }
        let (action, args) = match call.split_once('(') {
            Some((a, rest)) => (
                a,
                arguments(rest.trim_end().strip_suffix(')').unwrap_or(rest)),
            ),
            None => (call, Vec::new()),
        };
        out.push((
            number,
            Line::Route {
                method: first.to_uppercase(),
                path: template(path),
                action: action.trim().trim_start_matches('@').to_owned(),
                args,
            },
        ));
    }
    out
}

/// Files with routes: `conf/routes` and `conf/admin.routes`.
pub(crate) fn is_routes_file(rel: &str) -> bool {
    let (dir, name) = rel.rsplit_once('/').unwrap_or(("", rel));
    let conf = dir.rsplit('/').next() == Some("conf") || dir.ends_with("resources");
    conf && (name == "routes" || name.ends_with(".routes"))
}

/// The routes files with their lines, and the Scala files that may have routers.
struct Files<'a> {
    parsed: Vec<(&'a str, Vec<(u32, Line)>)>,
    scala: &'a [(String, String)],
}

pub(crate) fn read(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    files: &[(String, String)],
    scala: &[(String, String)],
) {
    let lines = files.iter();
    let all = Files {
        parsed: lines
            .map(|(rel, text)| (rel.as_str(), parse(text)))
            .collect(),
        scala,
    };
    let parsed = &all.parsed;
    let mut included = HashSet::new();
    for (rel, lines) in parsed {
        if is_root(rel) {
            let node = w.node(NAME, Origin::Made);
            follow(w, vm, &all, (rel, lines), node, &mut included);
        }
    }
    // A file nobody includes has routes at a place that is not known.
    for (rel, lines) in parsed {
        if !included.contains(*rel) && !is_root(rel) {
            let node = w.node(NAME, Origin::Orphan);
            follow(w, vm, &all, (rel, lines), node, &mut included);
        }
    }
}

fn is_root(rel: &str) -> bool {
    rel.rsplit('/').next() == Some("routes")
}

fn follow(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    all: &Files<'_>,
    (rel, lines): (&str, &[(u32, Line)]),
    node: usize,
    included: &mut HashSet<String>,
) {
    if !included.insert(rel.to_owned()) {
        return;
    }
    for (number, line) in lines {
        match line {
            Line::Include { prefix, router } => {
                // `admin.Routes` is made from `admin.routes`.
                let name = router.trim_end_matches("Routes").trim_end_matches('.');
                let wanted = format!("{name}.routes");
                let found = all
                    .parsed
                    .iter()
                    .find(|(r, _)| r.rsplit('/').next() == Some(wanted.as_str()));
                match found {
                    Some((r, lines)) => {
                        let child = w.below(node, Some(prefix.clone()));
                        follow(w, vm, all, (r, lines), child, included);
                    }
                    None if scala_router(w, all.scala, (node, prefix), router) => {}
                    None => {
                        let text = format!("-> {prefix} {router}");
                        let reason = "The routes included here were not found.";
                        w.need(rel, *number, &text, reason);
                    }
                }
            }
            Line::Route {
                method,
                path,
                action,
                args,
            } => {
                let route = one(w, vm, (rel, *number), (method, path), action, args);
                w.route(node, route);
            }
        }
    }
}

/// Add the routes of a router written in Scala. False when it has none.
fn scala_router(
    w: &mut Web<'_>,
    files: &[(String, String)],
    (node, prefix): (usize, &str),
    router: &str,
) -> bool {
    let Some((rel, cases)) = sird::routes(files, router) else {
        return false;
    };
    if cases.is_empty() {
        return false;
    }
    let child = w.below(node, Some(prefix.to_owned()));
    for case in cases {
        let Some(path) = &case.path else {
            let reason = "The path of this route is worked out at run time.";
            w.need(&rel, case.line, &case.method, reason);
            continue;
        };
        let mut reading = Reading::new();
        case.read(&mut reading);
        reading.replies.push(untold(Some(200)));
        let handler = case.calls.split('(').next().unwrap_or("").trim();
        let op = Op {
            method: case.method.clone(),
            path: path.trim_end_matches('/').to_owned(),
            file: rel.clone(),
            line: case.line,
            framework: NAME.to_owned(),
            handler: handler.to_owned(),
            notes: vec!["The code of this action was not found.".to_owned()],
            ..Op::default()
        };
        let route = Route {
            op,
            reading,
            ..Route::default()
        };
        w.route(child, route);
    }
    true
}

/// Schema of a type as a routes file writes it, and whether it may be missing.
fn schema(w: &Web<'_>, ty: &str) -> (Value, bool) {
    if spent() {
        return (unknown_schema(), false);
    }
    let (name, arg) = match ty.split_once('[') {
        Some((n, a)) => (n.trim(), Some(a.strip_suffix(']').unwrap_or(a).trim())),
        None => (ty, None),
    };
    match (last_part(name), arg) {
        ("Option" | "Optional", Some(a)) => (schema(w, a).0, true),
        ("List" | "Seq", Some(a)) => (json!({"type": "array", "items": schema(w, a).0}), true),
        ("OptionalInt" | "OptionalLong" | "OptionalDouble", _) => {
            (w.schemas.of(&Type::plain(last_part(name))), true)
        }
        _ => (w.schemas.of(&Type::plain(name)), false),
    }
}

fn one(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    (rel, line): (&str, u32),
    (method, path): (&str, &str),
    action: &str,
    args: &[Given],
) -> Route {
    let (class, name) = action.rsplit_once('.').unwrap_or(("", action));
    let (_, names) = crate::text::to_openapi_path(path);
    let mut op = Op {
        method: method.to_owned(),
        path: path.to_owned(),
        file: rel.to_owned(),
        line,
        framework: NAME.to_owned(),
        handler: format!("{}.{name}", last_part(class)),
        ..Op::default()
    };
    let mut reading = Reading::new();
    at(rel, line);
    for a in args {
        // The request itself, or a value the file sets.
        if a.fixed || matches!(last_part(&a.ty), "Request" | "RequestHeader") {
            continue;
        }
        let (mut schema, optional) = schema(w, &a.ty);
        if let Some(default) = &a.default {
            let value = match schema.get("type").and_then(Value::as_str) {
                Some("integer") => default.parse::<i64>().ok().map(Value::from),
                Some("boolean") => default.parse::<bool>().ok().map(Value::from),
                Some("string") => Some(Value::from(default.as_str())),
                _ => None,
            };
            if let Some(value) = value {
                schema["default"] = value;
            }
        }
        let place = if names.contains(&a.name) {
            Place::Path
        } else {
            Place::Query
        };
        reading.param(place, &a.name, schema, !optional && a.default.is_none());
    }
    if last_part(class) == "Assets" {
        reading.send(200, "*/*", json!({"type": "string", "format": "binary"}));
        return Route {
            op,
            reading,
            ..Route::default()
        };
    }
    let found = vm.prog.class(class).cloned().and_then(|c| {
        Some((
            vm.prog.find_method(&Type::plain(&c.fq), name, args.len())?,
            c,
        ))
    });
    let Some(((func, at), class)) = found else {
        // The controller is written in another language or generated.
        reading.replies.push(untold(Some(200)));
        op.notes
            .push("The code of this action was not found.".to_owned());
        return Route {
            op,
            reading,
            ..Route::default()
        };
    };
    let Some(scope) = vm.prog.func_scope(&func) else {
        return Route {
            op,
            reading,
            ..Route::default()
        };
    };
    let mut given: Args = Vec::new();
    for p in &func.params {
        let ty = p.ty.as_ref().map(|t| vm.prog.resolve(t, &scope, &[]));
        given.push((None, ty.map_or(Val::Unknown, |t| vm.instance(w, &t))));
    }
    let on = Val::Obj(vm.injected(&class, Type::plain(&class.fq)));
    let (mut ran, val) = w.handle_method(vm, &func, on, given);
    results(w, vm, &mut ran, &val);
    reading.absorb(&ran);
    reading.take_request(&ran);
    reading.keys = ran.keys;
    reading.words = ran.words;
    let act = Action {
        told: Rc::clone(&func),
        func,
        ty: at,
        scope,
    };
    let own = act.annos(vm);
    op.description.clone_from(&act.func.doc);
    let secured = guard(w, vm, &own, &act.scope).or_else(|| {
        let scope = vm.prog.scope_of(&class)?;
        guard(w, vm, &class.annos, &scope)
    });
    let secured = secured.map(|(login, replies)| {
        for reply in replies {
            add_reply(&mut reading.replies, reply);
        }
        login
    });
    // Values and bodies that cannot be read are turned down before the action.
    let parsed = reading.params.iter().any(|p| {
        matches!(p.place, Place::Path | Place::Query)
            && matches!(
                p.schema["type"].as_str(),
                Some("integer" | "number" | "boolean")
            )
    });
    if (parsed || reading.bodies.iter().any(|b| b.mime == JSON)) && !own_errors(vm, rel) {
        add_reply(&mut reading.replies, with_body(Some(400), HTML, text()));
    }
    let mut route = Route {
        op,
        reading,
        class: class.fq.clone(),
        login: login_of(vm, &own, &act.scope, true).or(secured),
        ..Route::default()
    };
    docs::state(w, vm, &act.scope, (&own, &class.annos), &mut route);
    route
}

/// Whether the program has its own pages for errors.
fn own_errors(vm: &Vm<'_>, file: &str) -> bool {
    let named = vm.prog.config.get(file, "play.http.errorHandler").is_some();
    named
        || vm.prog.all_classes().iter().any(|c| {
            let of = [
                "HttpErrorHandler",
                "DefaultHttpErrorHandler",
                "JsonHttpErrorHandler",
            ];
            vm.prog.ancestor(c, &of).is_some()
        })
}

/// `@Security.Authenticated(X.class)`: what `X` looks at, and what it answers
/// without a login.
fn guard(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    annos: &[Anno],
    scope: &Scope,
) -> Option<(Login, Vec<Reply>)> {
    let a = annos.iter().find(|a| a.name == "Authenticated")?;
    let named = class_arg(vm, a.value(), scope);
    let mut keys = vec![Scheme::Cookie("PLAY_SESSION".to_owned())];
    let mut replies = Vec::new();
    if let Some(class) = named.and_then(|t| vm.prog.class(&t.name).cloned()) {
        let ty = Type::plain(&class.fq);
        let on = Val::Obj(vm.injected(&class, ty.clone()));
        let request = || vec![(None, Val::Host(REQ, 0))];
        if let Some((func, _)) = vm.prog.find_method(&ty, "getUsername", 1) {
            keys = w
                .handle_method(vm, &func, on.clone(), request())
                .0
                .login()
                .1;
        }
        if let Some((func, _)) = vm.prog.find_method(&ty, "onUnauthorized", 1) {
            let (_, val) = w.handle_method(vm, &func, on, request());
            replies = answers(&w.schemas, vm, &val, STYLE);
        }
    }
    if replies.is_empty() {
        replies.push(untold(Some(401)));
    }
    Some((Login::Need(keys), replies))
}

/// Replies of an action, pages of the template engine included.
fn results(w: &Web<'_>, vm: &Vm<'_>, reading: &mut Reading, val: &Val) {
    for v in val.each() {
        let page = matches!(&v, Val::Sym(s) if s.args.iter().any(|(_, a)| is_page(a)));
        for mut reply in answers(&w.schemas, vm, &v, STYLE) {
            if page && reply.unknown {
                reply.mime = Some(HTML.to_owned());
                reply.schema = Some(text());
                reply.unknown = false;
            }
            reading.answer(reply);
        }
    }
}

/// `views.html.index.render(...)`
fn is_page(val: &Val) -> bool {
    let mut at = Some(val.clone());
    while let Some(Val::Sym(s)) = at {
        if s.name == "views" {
            return true;
        }
        at = s.recv.clone();
    }
    false
}

// ---- requests and RoutingDsl ----

pub(crate) struct Play;

impl Dialect for Play {
    fn packages(&self) -> &[&str] {
        &["play.routing", "play.mvc"]
    }

    fn triggers(&self) -> &[&str] {
        &["routingTo", "routingAsync", "routeTo", "routeAsync"]
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        matches!(
            ty.name.as_str(),
            "Http.Request" | "play.mvc.Http.Request" | "Http.RequestHeader"
        )
        .then_some(Val::Host(REQ, 0))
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
        (ty.simple() == "RoutingDsl").then(|| Val::Host(DSL, w.node(NAME, Origin::Made)))
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if is_static(c, &["RoutingDsl"]) && c.name == "fromComponents" {
            return Some(Val::Host(DSL, w.node(NAME, Origin::Made)));
        }
        match c.recv? {
            Val::Host(DSL, id) => {
                if c.name == "build" {
                    return Some(Val::Unknown);
                }
                let method = match verb(c.name) {
                    Some(m) => m.to_owned(),
                    None if c.name == "match" => method_of(c.arg(0)?)?,
                    None => return None,
                };
                let path = path_arg(w, frame, c, c.last());
                let kept = Kept {
                    node: *id,
                    methods: vec![method],
                    flag: path.is_none(),
                    paths: path.iter().map(|p| template(p)).collect(),
                    line: c.line,
                    ..Kept::default()
                };
                Some(Val::Host(ROUTE, w.keep(kept)))
            }
            Val::Host(ROUTE, k) => {
                let kept = w.kept[*k].clone();
                if !kept.flag {
                    let handler = c.last()?;
                    to(w, vm, frame, &kept, handler);
                }
                Some(Val::Host(DSL, kept.node))
            }
            Val::Host(REQ, _) => request(w, c),
            Val::Host(BODY, _) => body(w, c),
            Val::Host(FORMS, _) => match c.name {
                "get" | "getOrDefault" | "field" | "rawData" => {
                    if let (Some(name), Some(now)) = (c.str(0), w.now()) {
                        now.form_field(name, text(), false);
                    }
                    Some(Val::Typed(text_type()))
                }
                _ => None,
            },
            // `forms.form(Order.class).bindFromRequest(request)`
            Val::Sym(s) if c.name == "bindFromRequest" => {
                let ty = s.args.iter().find_map(|(_, v)| match v {
                    Val::Type(t) => Some(t.clone()),
                    _ => None,
                });
                match ty {
                    Some(ty) => {
                        w.typed_body(FORM, &ty, true);
                        Some(c.recv?.clone())
                    }
                    None => {
                        w.now()?
                            .body(FORM, json!({"type": "object", "properties": {}}), true);
                        Some(Val::Host(FORMS, 0))
                    }
                }
            }
            _ => None,
        }
    }
}

fn to(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, kept: &Kept, handler: &Val) {
    let path = kept.paths.first().cloned().unwrap_or_default();
    let (_, names) = crate::text::to_openapi_path(&path);
    // The request first, then one argument for each parameter.
    let mut args: Args = vec![(None, Val::Host(REQ, 0))];
    let mut types = Vec::new();
    if let Val::Fn(f) = handler {
        for (p, name) in f.params().iter().skip(1).zip(&names) {
            let ty =
                p.ty.as_ref()
                    .map_or_else(text_type, |t| vm.resolve(t, &f.frame));
            args.push((None, Val::Typed(ty.clone())));
            types.push((name.clone(), ty));
        }
    }
    let (mut reading, val) = w.handle(vm, handler, None, args);
    for (name, ty) in types {
        let schema = w.schemas.of(&unwrap(&ty));
        reading.param(Place::Path, &name, schema, true);
    }
    results(w, vm, &mut reading, &val);
    let spot = Spot {
        frame,
        node: kept.node,
        line: kept.line,
    };
    for method in &kept.methods {
        register(
            w,
            spot,
            (method, &join("", &path)),
            handler,
            reading.copy(),
            None,
        );
    }
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    Some(match c.name {
        "body" => Val::Host(BODY, 0),
        "queryString" | "getQueryString" if first.is_some() => {
            w.value(Place::Query, first, None, false)
        }
        "header" | "getHeader" => w.value(Place::Header, first, None, false),
        "cookie" | "getCookie" => w.value(Place::Cookie, first, None, false),
        "headers" | "getHeaders" => Val::Host(REQ, 0),
        "get" => w.value(Place::Header, first, None, false),
        "session" => {
            if let Some(now) = w.now() {
                let key = crate::model::Scheme::Cookie("PLAY_SESSION".to_owned());
                if !now.keys.contains(&key) {
                    now.keys.push(key);
                }
            }
            Val::Unknown
        }
        _ => return None,
    })
}

fn body(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    Some(match c.name {
        "asJson" | "asText" | "asBytes" | "asXml" | "asRaw" => w.raw_body(),
        "as" | "parseJson" => match c.given_type() {
            Some(ty) if ty.simple() != "JsonNode" => {
                w.typed_body(crate::langs::oo::handler::JSON, &ty, true)
            }
            _ => w.raw_body(),
        },
        "asFormUrlEncoded" => {
            w.now()?
                .body(FORM, json!({"type": "object", "properties": {}}), true);
            Val::Host(FORMS, 0)
        }
        "asMultipartFormData" => {
            let files = w.uploads();
            w.now()?.need_body();
            files
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::{body, *};

    #[test]
    fn routes_lines_are_taken_apart() {
        let lines = parse(
            "# comment\n+ nocsrf\nGET /a/$id<[0-9]+> controllers.A.b(id: Long, p: Int ?= 1, v = \"x\")\n->  /admin admin.Routes\n",
        );
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].0, 3);
        let Line::Route { path, args, .. } = &lines[0].1 else {
            panic!("a route")
        };
        assert_eq!(path, "/a/{id}");
        assert_eq!(args[1].default.as_deref(), Some("1"));
        assert!(args[2].fixed);
    }

    #[test]
    fn a_routes_file_with_an_included_one() {
        let api = java(&[
            (
                "conf/routes",
                "GET   /                controllers.Home.index()\nGET   /kegs/:id        controllers.Kegs.show(request: Request, id: Long, full: Boolean ?= false)\nPOST  /kegs            controllers.Kegs.add(request: Request)\nGET   /assets/*file    controllers.Assets.versioned(path=\"/public\", file: Asset)\n->    /admin           admin.Routes\n",
            ),
            ("conf/admin.routes", "DELETE /kegs/:id  controllers.Kegs.drop(id: Long)\n"),
            ("conf/application.conf", "play.http.context = \"/shop\"\n"),
            (
                "app/controllers/Kegs.java",
                r#"
package controllers;
import com.fasterxml.jackson.databind.JsonNode;
import play.libs.Json;
import play.mvc.*;

public class Kegs extends Controller {
    public static class Keg { public long id; public String name; }

    public Result show(Http.Request request, Long id, boolean full) {
        if (id < 0) return notFound();
        return ok(Json.toJson(new Keg()));
    }
    public Result add(Http.Request request) {
        JsonNode json = request.body().asJson();
        Keg keg = Json.fromJson(json, Keg.class);
        return created(Json.toJson(keg));
    }
    public Result drop(Long id) { return noContent(); }
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /shop/admin/kegs/{id}",
                "GET /shop",
                "GET /shop/assets/{file}",
                "GET /shop/kegs/{id}",
                "POST /shop/kegs",
            ]
        );
        let show = api.op("GET /shop/kegs/{id}");
        assert_eq!(params(show), ["path id integer!", "query full boolean"]);
        // An id that is no number never gets to the method.
        assert_eq!(
            statuses(show),
            ["200 application/json Keg", "400 text/html string", "404"]
        );
        let add = api.op("POST /shop/kegs");
        assert_eq!(body(add), "application/json Keg!");
        // So does a body that is no JSON.
        assert_eq!(
            statuses(add),
            ["201 application/json Keg", "400 text/html string"]
        );
        assert_eq!(
            statuses(api.op("DELETE /shop/admin/kegs/{id}")),
            ["204", "400 text/html string"]
        );
    }

    #[test]
    fn a_router_written_in_code() {
        let api = java(&[(
            "app/Main.java",
            r#"
import play.routing.*;
import play.mvc.*;
import static play.mvc.Results.*;

class Main {
    Router router(RoutingDsl unused, play.mvc.BodyParser.Default parser) {
        return new RoutingDsl(parser)
            .GET("/hello/:to").routingTo((request, to) -> ok("Hello " + to))
            .build();
    }
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /hello/{to}"]);
        assert_eq!(
            statuses(api.op("GET /hello/{to}")),
            ["200 text/plain string"]
        );
    }
}
