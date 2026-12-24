//! Falco: ASP.NET Core endpoints whose handlers are functions of the request.

use serde_json::json;

use super::fsharp::*;
use super::http::{add_constrained, host_of, scheme_name, template, CTX};
use super::minimal::{APP, NAME as ASPNET};
use crate::langs::oo::common::{method_of, verb};
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{empty, mime_named, untold, BINARY, FORM, JSON, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{text, Dialect, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::model::Place;

const NAME: &str = "falco";
/// Values of a request: 1 the path, 2 the query, 3 headers, 4 the form, 5 cookies.
const READER: &str = "falco.reader";
/// The block of `webHost { }`.
const HOST: &str = "falco.host";

pub(crate) struct Falco;

fn uses(frame: &Frame) -> bool {
    let unit = &frame.scope.unit;
    unit.is_fsharp() && unit.imports_from("Falco")
}

/// How this reader calls a function of the library, by its module and name.
fn known(owner: &str, name: &str) -> Option<String> {
    let module = match owner {
        "" | "Routing" | "Falco" => {
            return is_endpoint(name).then(|| format!("route {name}"));
        }
        "Response" | "Request" | "Services" => owner,
        _ => return None,
    };
    let full = format!("{module}.{name}");
    arity(&full).map(|_| full)
}

fn is_endpoint(name: &str) -> bool {
    let plain = name.strip_prefix("map").map(str::to_lowercase);
    let plain = plain.as_deref().unwrap_or(name);
    let is_verb = verb(plain).is_some() && plain == plain.to_lowercase();
    is_verb || matches!(plain, "any" | "all") || name == "route"
}

/// How many arguments a function takes before it is a handler or a value.
fn arity(name: &str) -> Option<usize> {
    if let Some(plain) = name.strip_prefix("route ") {
        return Some(if plain == "route" || plain.starts_with("map") {
            3
        } else {
            2
        });
    }
    Some(match name {
        "Response.ofEmpty" | "Response.signOut" => 0,
        "Response.ofPlainText"
        | "Response.ofJson"
        | "Response.ofHtml"
        | "Response.ofHtmlString"
        | "Response.ofHtmlCsrf"
        | "Response.withStatusCode"
        | "Response.withHeaders"
        | "Response.withContentType"
        | "Response.redirectTemporarily"
        | "Response.redirectPermanently"
        | "Response.signOutAndRedirect" => 1,
        "Response.ofJsonOptions"
        | "Response.ofFragment"
        | "Response.ofFragmentCsrf"
        | "Response.ofString"
        | "Response.withCookie"
        | "Response.signIn"
        | "Response.challengeWithRedirect"
        | "Response.challengeAndRedirect"
        | "Response.challengeOptions" => 2,
        "Response.ofBinary"
        | "Response.signInAndRedirect"
        | "Response.signInOptions"
        | "Response.withCookieOptions" => 3,
        "Response.ofAttachment" => 4,
        "Request.getRoute"
        | "Request.getQuery"
        | "Request.getHeaders"
        | "Request.getCookies"
        | "Request.getForm"
        | "Request.getFormSecure"
        | "Request.getJson"
        | "Request.getBodyString" => 0,
        "Request.getJsonOptions" | "Request.getCookie" => 1,
        "Request.mapJson" | "Request.bodyString" | "Request.mapFormStream" => 1,
        "Request.mapRoute"
        | "Request.mapQuery"
        | "Request.mapForm"
        | "Request.mapHeaders"
        | "Request.mapCookie"
        | "Request.mapJsonOptions"
        | "Request.mapJsonOption"
        | "Request.ifAuthenticated"
        | "Request.ifNotAuthenticated" => 2,
        "Request.mapFormSecure" | "Request.ifAuthenticatedInRole" | "Request.authenticate" => 3,
        "Request.ifAuthenticatedWithScope" => 4,
        "Services.inject" => 1,
        _ => return None,
    })
}

impl Dialect for Falco {
    fn packages(&self) -> &[&str] {
        &["Falco"]
    }

    fn triggers(&self) -> &[&str] {
        &["UseFalco", "webHost", "@endpoints", "UseFalcoEndpoints"]
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        line: u32,
    ) -> Option<Val> {
        let is_part =
            |v: &Val| view(w, v, known).is_some_and(|p| !p.name.starts_with("Request.get"));
        // A function that ends in a handler is one as well.
        let joins = op == ">>" && uses(frame) && is_part(left);
        joins.then(|| part(w, frame, line, "compose", vec![left.clone(), right.clone()]))
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        // `form?name`, `form.Files`
        match recv {
            Val::Host(READER, 4) if name == "Files" => Some(w.uploads()),
            Val::Host(READER, _) if matches!(name, "Files" | "Keys") => Some(Val::Unknown),
            Val::Host(READER, place) => Some(read(w, *place, &Val::str(name), None)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(on @ Val::Host(PART, _)) if c.name == "invoke" && uses(frame) => {
                if w.now().is_some() {
                    run(w, vm, frame, on);
                    return Some(Val::Null);
                }
                return Some(on.clone());
            }
            Some(Val::Host(READER, place)) => return reader(w, c, *place),
            Some(recv) if matches!(c.name, "UseFalco" | "UseFalcoEndpoints") => {
                let node = application(w, Some(recv));
                mount(w, vm, frame, node, c.arg(0)?);
                return Some(recv.clone());
            }
            Some(recv @ Val::Host(APP, _)) if c.name.starts_with("UseFalco") => {
                return Some(recv.clone());
            }
            _ => {}
        }
        if !uses(frame) {
            return None;
        }
        if c.recv.is_none() && c.name == "webHost" {
            let block = c.last().filter(|v| v.is_fn())?.clone();
            let app = w.node(ASPNET, Origin::Made);
            vm.invoke_on(w, &block, Val::Host(HOST, app), Vec::new());
            return Some(Val::Host(APP, app));
        }
        if let (Some(name), Some(Val::Host(HOST, app))) =
            (c.name.strip_prefix('@'), frame.this.last())
        {
            if name == "endpoints" {
                mount(w, vm, frame, *app, c.arg(0)?);
            }
            return Some(Val::Null);
        }
        let name = known(owner_of(c.recv)?, c.name)?;
        library(w, vm, frame, c, &name)
    }
}

/// A call of a function of the library, perhaps with the request at its end.
fn library(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, name: &str) -> Option<Val> {
    let mut args: Vec<Val> = c.args.iter().map(|(_, v)| v.clone()).collect();
    let mut needed = arity(name)?;
    let ends = args
        .last()
        .is_some_and(|v| matches!(host_of(v), Some((CTX, _))));
    // Older versions leave out the name of the login method.
    if ends && args.len() > needed && name.starts_with("Request.if") {
        needed = args.len() - 1;
    }
    if args.len() < needed {
        return Some(waiting(c));
    }
    let rest = args.split_off(needed);
    args.extend(c.types.first().cloned().map(Val::Type));
    if name.starts_with("Request.get") {
        return if ends && w.now().is_some() {
            got(w, name, c)
        } else {
            Some(waiting(c))
        };
    }
    let made = part(w, frame, c.line, name, args);
    if rest.is_empty() || w.now().is_none() {
        return Some(made);
    }
    run(w, vm, frame, &made);
    // What changes the response hands the request on.
    Some(if name.starts_with("Response.with") {
        Val::Host(CTX, 0)
    } else {
        Val::Null
    })
}

// ---- routes ----

fn mount(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, app: usize, given: &Val) {
    let node = w.node(NAME, Origin::Made);
    w.mount(node, app, Some(String::new()), Vec::new());
    endpoints(w, vm, frame, node, given);
}

fn endpoints(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, node: usize, given: &Val) {
    if spent() {
        return;
    }
    if let Val::List(list) | Val::Any(list) = given {
        for item in list {
            endpoints(w, vm, frame, node, item);
        }
        return;
    }
    let p = view(w, given, known);
    let Some(p) = p.filter(|p| p.name.starts_with("route ")) else {
        let file = frame.file();
        let reason = "The list of routes is worked out at run time.";
        w.need(&file, given_line(given), "UseFalco", reason);
        return;
    };
    reached(w, given);
    let name = p.name.trim_start_matches("route ");
    let plain = name.strip_prefix("map").unwrap_or(name).to_lowercase();
    let at = usize::from(name == "route");
    let Val::Str(raw) = p.arg(at) else {
        w.need(
            &p.file,
            p.line,
            name,
            "The path of this route is worked out at run time.",
        );
        return;
    };
    let mut wanted: Vec<(String, Val)> = Vec::new();
    match plain.as_str() {
        "route" => {
            let method = method_of(&p.arg(0)).unwrap_or_else(|| "ANY".to_owned());
            wanted.push((method, p.arg(2)));
        }
        "all" => {
            for pair in pairs(p.args.last()) {
                let Val::List(pair) = pair else { continue };
                let [method, handler] = pair.as_slice() else {
                    continue;
                };
                if let Some(method) = method_of(method) {
                    wanted.push((method, handler.clone()));
                }
            }
            if wanted.is_empty() {
                w.need(
                    &p.file,
                    p.line,
                    name,
                    "The methods of this route are worked out at run time.",
                );
            }
        }
        "any" => wanted.push(("ANY".to_owned(), p.arg(p.args.len() - 1))),
        _ => {
            let method = verb(&plain).unwrap_or("ANY").to_owned();
            wanted.push((method, p.arg(p.args.len() - 1)));
        }
    }
    let map = name.starts_with("map").then(|| p.arg(1));
    let path = template(&raw);
    let names = crate::langs::oo::common::path_names(&path);
    let own = frame_in(vm, frame, &p.file);
    for (method, handler) in wanted {
        add(
            w,
            (&own, node, p.line),
            (&[method], &path),
            &handler,
            &mut |w, _| {
                let (mut reading, login) = collect(w, vm, &[], |w| {
                    let Some(map) = &map else {
                        run(w, vm, &own, &handler);
                        return;
                    };
                    let given = vm.give(w, &own, map, plain_one(Val::Host(READER, 1)));
                    let inner = vm.give(w, &own, &handler, plain_one(given));
                    run(w, vm, &own, &inner);
                });
                for name in &names {
                    let known = reading
                        .params
                        .iter()
                        .any(|p| p.place == Place::Path && p.name == *name);
                    if !known {
                        reading.param(Place::Path, name, text(), true);
                    }
                }
                add_constrained(w, &mut reading, &raw);
                (reading, login)
            },
        );
    }
}

/// The tuples of a list.
fn pairs(val: Option<&Val>) -> &[Val] {
    match val {
        Some(Val::List(list)) => list,
        _ => &[],
    }
}

fn plain_one(val: Val) -> Vec<(Option<String>, Val)> {
    plain(vec![val])
}

fn given_line(val: &Val) -> u32 {
    match val {
        Val::Sym(s) => s.line,
        _ => 1,
    }
}

// ---- requests ----

/// Read one value by its name.
fn read(w: &mut Web<'_>, place: usize, name: &Val, ty: Option<&Type>) -> Val {
    let at = match place {
        1 => return w.loose_value(Some(name), ty),
        2 => Place::Query,
        3 => Place::Header,
        5 => Place::Cookie,
        _ => {
            let schema = ty.map_or_else(text, |t| w.schemas.of(t));
            if let (Val::Str(name), Some(now)) = (name, w.now()) {
                now.form_field(name, schema, false);
            }
            let ty = ty.cloned().unwrap_or_else(|| Type::plain("String"));
            return Val::Typed(ty);
        }
    };
    w.value(at, Some(name), ty, false)
}

/// `route.GetInt "id"` and its relatives.
fn reader(w: &mut Web<'_>, c: &CallIn<'_>, place: usize) -> Option<Val> {
    let name = c.arg(0)?;
    if place == 4 && matches!(c.name, "GetFile" | "TryGetFile") {
        let files = w.uploads();
        w.upload(Some(name));
        return Some(files);
    }
    let kind = c
        .name
        .trim_start_matches("Try")
        .strip_prefix("Get")
        .unwrap_or("");
    let (kind, list) = match kind
        .strip_suffix("List")
        .or_else(|| kind.strip_suffix("Array"))
    {
        Some(kind) => (kind, true),
        None => (kind, false),
    };
    let ty = match kind {
        "" | "String" | "StringNonEmpty" => "String",
        "Int" | "Int16" | "Int32" => "int",
        "Int64" => "long",
        "Boolean" | "Bool" => "bool",
        "Guid" => "Guid",
        "Float" => "double",
        "Decimal" => "decimal",
        "DateTime" => "DateTime",
        "DateTimeOffset" => "DateTimeOffset",
        "TimeSpan" => "TimeSpan",
        _ => return None,
    };
    let ty = Type::plain(ty);
    let ty = if list { Type::array(ty) } else { ty };
    Some(read(w, place, name, Some(&ty)))
}

/// What `Request.getQuery ctx` and its relatives give.
fn got(w: &mut Web<'_>, name: &str, c: &CallIn<'_>) -> Option<Val> {
    Some(match name {
        "Request.getRoute" => Val::Host(READER, 1),
        "Request.getQuery" => Val::Host(READER, 2),
        "Request.getHeaders" => Val::Host(READER, 3),
        "Request.getForm" | "Request.getFormSecure" => form(w),
        "Request.getCookies" => Val::Host(READER, 5),
        "Request.getCookie" => w.value(Place::Cookie, c.arg(0), None, false),
        "Request.getBodyString" => w.raw_body(),
        _ => match c.types.first() {
            Some(ty) => w.typed_body(JSON, ty, true),
            None => w.raw_body(),
        },
    })
}

fn form(w: &mut Web<'_>) -> Val {
    if let Some(now) = w.now() {
        now.body(FORM, json!({"type": "object", "properties": {}}), true);
    }
    Val::Host(READER, 4)
}

// ---- handlers ----

/// Run a handler for the request that is being read.
fn run(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, h: &Val) {
    if spent() {
        return;
    }
    if let Val::Any(list) = h {
        ways(w, list, |w, one| run(w, vm, frame, one));
        return;
    }
    match view(w, h, known) {
        Some(p) if p.name == "compose" => {
            run(w, vm, frame, &p.arg(0));
            run(w, vm, frame, &p.arg(1));
        }
        Some(p) if p.name.starts_with("Request.") || p.name.starts_with("Services.") => {
            request(w, vm, frame, &p);
        }
        Some(p) => response(w, vm, &p),
        None if matches!(h, Val::Fn(_)) => run_with(w, vm, frame, h, vec![Val::Host(CTX, 0)]),
        None if matches!(h, Val::Null | Val::Host(..)) => {}
        None => {
            if let Some(now) = w.now() {
                now.answer(untold(Some(200)));
            }
        }
    }
}

fn request(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, p: &Part) {
    let last = p.args.last().cloned().unwrap_or(Val::Unknown);
    let given = match p.name.trim_start_matches("Request.") {
        "mapRoute" => vm.give(w, frame, &p.arg(0), plain_one(Val::Host(READER, 1))),
        "mapQuery" => vm.give(w, frame, &p.arg(0), plain_one(Val::Host(READER, 2))),
        "mapHeaders" => vm.give(w, frame, &p.arg(0), plain_one(Val::Host(READER, 3))),
        "mapCookie" => vm.give(w, frame, &p.arg(0), plain_one(Val::Host(READER, 5))),
        "mapForm" => {
            let form = form(w);
            vm.give(w, frame, &p.arg(0), plain_one(form))
        }
        "mapFormSecure" => {
            // The last function answers a request whose token is wrong.
            let form = form(w);
            let given = vm.give(w, frame, &p.arg(0), plain_one(form));
            let inner = vm.give(w, frame, &p.arg(1), plain_one(given));
            ways(w, &[inner, last], |w, one| run(w, vm, frame, one));
            return;
        }
        "mapFormStream" => form(w),
        "bodyString" => w.raw_body(),
        "mapJson" | "mapJsonOptions" | "mapJsonOption" => match model(vm, p.ty.clone(), &last) {
            Some(ty) => w.typed_body(JSON, &ty, true),
            None => w.raw_body(),
        },
        "Services.inject" => match model(vm, p.ty.clone(), &last) {
            Some(ty) => vm.instance(w, &ty),
            None => Val::Unknown,
        },
        _ => {
            guarded(w, vm, frame, p);
            return;
        }
    };
    let inner = vm.give(w, frame, &last, plain_one(given));
    run(w, vm, frame, &inner);
}

/// `Request.ifAuthenticated "Bearer" handler` and its relatives.
fn guarded(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, p: &Part) {
    let handlers: Vec<Val> = p
        .args
        .iter()
        .filter(|v| v.is_fn() || view(w, v, known).is_some())
        .cloned()
        .collect();
    if p.name != "Request.ifNotAuthenticated" && p.name != "Request.authenticate" {
        let scheme = p.args.first().filter(|_| handlers.len() < p.args.len());
        need_login(w, scheme.and_then(scheme_name));
    }
    if p.name == "Request.authenticate" {
        // The handler gets the result of the login and decides itself.
        let last = p.args.last().cloned().unwrap_or(Val::Unknown);
        let inner = vm.give(w, frame, &last, plain_one(Val::Unknown));
        run(w, vm, frame, &inner);
        return;
    }
    ways(w, &handlers, |w, one| run(w, vm, frame, one));
}

fn response(w: &mut Web<'_>, vm: &Vm<'_>, p: &Part) {
    let first = p.arg(0);
    let last = p.args.last().cloned().unwrap_or(Val::Unknown);
    match p.name.trim_start_matches("Response.") {
        "ofPlainText" | "ofString" => w.send_value(vm, &last, 200, Some(TEXT)),
        "ofJson" | "ofJsonOptions" => w.send_value(vm, &last, 200, Some(JSON)),
        "ofHtml" | "ofHtmlString" | "ofHtmlCsrf" | "ofFragment" | "ofFragmentCsrf" => send_html(w),
        "ofEmpty" => {
            if let Some(now) = w.now() {
                now.send_nothing(200);
            }
        }
        "ofBinary" | "ofAttachment" => {
            let at = usize::from(p.name.ends_with("ofAttachment"));
            let mime = p.arg(at).word().and_then(|m| mime_named(&m));
            if let Some(now) = w.now() {
                let schema = json!({"type": "string", "format": "binary"});
                now.send(200, mime.as_deref().unwrap_or(BINARY), schema);
            }
        }
        "withStatusCode" => {
            let status = status_of(&first);
            if let Some(now) = w.now() {
                now.status(status);
            }
        }
        "withContentType" => content_type(w, &first),
        "withHeaders" => {
            for pair in pairs(Some(&first)) {
                let Val::List(pair) = pair else { continue };
                if let [Val::Str(name), value] = pair.as_slice() {
                    if name.eq_ignore_ascii_case("content-type") {
                        content_type(w, value);
                    }
                }
            }
        }
        name if name.contains("edirect") && !name.starts_with("challenge") => {
            let status = if name == "redirectPermanently" {
                301
            } else {
                302
            };
            if let Some(now) = w.now() {
                now.answer(empty(status));
            }
        }
        name if name.starts_with("challenge") => {
            // The login method decides between 401 and a redirect.
            if let Some(now) = w.now() {
                now.answer(untold(None));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn endpoints_requests_and_responses() {
        let api = dotnet(&[(
            "src/Program.fs",
            r#"module Shop.Program

open Falco
open Falco.Routing
open Microsoft.AspNetCore.Builder

type Order = { Id: int; Note: string }

let find : HttpHandler = fun ctx ->
    let route = Request.getRoute ctx
    let id = route.GetInt "id"
    if id = 0 then
        (Response.withStatusCode 404 >> Response.ofPlainText "none") ctx
    else
        Response.ofJson { Id = id; Note = "" } ctx

let search : HttpHandler =
    Request.mapQuery (fun q -> q.GetString "term") (fun term -> Response.ofPlainText term)

let save : HttpHandler =
    Request.mapJson (fun (order: Order) ->
        Response.withStatusCode 201
        >> Response.ofJson order)

let endpoints =
    [
        get "/orders/{id:int}" find
        get "/orders" search
        all "/orders/save" [
            POST, save
            PUT, save
        ]
        mapGet "/hello/{name}" (fun r -> r.GetString "name") Response.ofPlainText
        post "/secret" (Request.ifAuthenticated "Bearer" (Response.ofPlainText "ok"))
    ]

let wapp = WebApplication.Create()

wapp.UseRouting()
    .UseFalco(endpoints)
    .Run(Response.ofPlainText "Not found")
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /hello/{name}",
                "GET /orders",
                "GET /orders/{id}",
                "POST /orders/save",
                "POST /secret",
                "PUT /orders/save",
            ]
        );
        let one = api.op("GET /orders/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(
            statuses(one),
            ["200 application/json Order", "404 text/plain string"]
        );
        assert_eq!(params(api.op("GET /orders")), ["query term string"]);
        let save = api.op("PUT /orders/save");
        assert_eq!(body(save), "application/json Order!");
        assert_eq!(statuses(save), ["201 application/json Order"]);
        assert_eq!(
            statuses(api.op("GET /hello/{name}")),
            ["200 text/plain string"]
        );
        assert_eq!(auth(api.op("POST /secret")), "unknown");
    }

    #[test]
    fn the_host_block_of_older_versions() {
        let api = dotnet(&[(
            "src/Program.fs",
            "module Program\nopen Falco\nopen Falco.Routing\nopen Falco.HostBuilder\n\nwebHost [||] {\n    endpoints [\n        get \"/\" (Response.ofPlainText \"hi\")\n    ]\n}\n",
        )]);
        assert_eq!(api.lines(), ["GET /"]);
    }
}
