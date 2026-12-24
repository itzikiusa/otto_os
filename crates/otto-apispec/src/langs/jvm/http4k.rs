//! Http4k: `"/path" bind GET to handler`, `routes(...)`, lenses and contracts.

use crate::langs::oo::answers::{answers, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Sym, Target, Val, Vm};
use crate::langs::oo::handler::{mime_named, Reading, FORM, HTML, JSON, MULTIPART, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{join, Dialect, Guard, Kept, Login, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::langs::oo::values::header_name;
use crate::model::{Place, Reply, Scheme};

const APP: &str = "http4k";
/// A path with or without its method, not yet bound to a handler.
const PATH: &str = "http4k.path";
const REQ: &str = "http4k.request";
const META: &str = "http4k.meta";
const CONTRACT: &str = "http4k.contract";
/// `GET to handler` without a path, for the router it is given to.
const PAIR: &str = "http4k.pair";
/// A handler behind a filter.
const BEHIND: &str = "http4k.behind";

const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: Some(200),
    absent: None,
};

pub(crate) struct Http4k;

impl Dialect for Http4k {
    fn packages(&self) -> &[&str] {
        &["org.http4k"]
    }

    fn triggers(&self) -> &[&str] {
        &["bind", "bindContract", "routes", "contract", "to", "then"]
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        (ty.name == "Request").then_some(Val::Host(REQ, 0))
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Host(REQ, _), "body" | "bodyString") => Some(w.raw_body()),
            _ => None,
        }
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
        match to {
            Target::Member(Val::Host(CONTRACT, id), name) => {
                if name == "security" {
                    if let Some(login) = security(val) {
                        w.guard(*id, Guard::login(login));
                    }
                }
                if name == "descriptionPath" {
                    if let Val::Str(path) = val {
                        let kept = Kept {
                            node: *id,
                            text: Some(path.clone()),
                            ..Kept::default()
                        };
                        w.keep(kept);
                    }
                }
                true
            }
            Target::Member(Val::Host(META, k), name) => {
                match (name.as_str(), val) {
                    ("security", v) => w.kept[*k].login = security(v),
                    ("summary" | "description", Val::Str(s)) if w.kept[*k].text.is_none() => {
                        w.kept[*k].text = Some(s.clone());
                    }
                    _ => {}
                }
                true
            }
            _ => false,
        }
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        line: u32,
    ) -> Option<Val> {
        match (op, left) {
            // `routes += route` inside a contract.
            ("+=", Val::Sym(s)) if s.name == "routes" => {
                let id = contract_around(frame)?;
                for child in hosts_in(right, APP) {
                    w.mount(child, id, Some(String::new()), Vec::new());
                }
                Some(Val::Null)
            }
            // `queries += Query.int().optional("page")` inside `meta`.
            ("+=", Val::Sym(s)) if frame.host().is_some_and(|(k, _)| k == META) => {
                if matches!(s.name.as_str(), "queries" | "headers" | "cookies") {
                    if let Some(l) = lens(right) {
                        read_lens(w, &l);
                    }
                }
                Some(Val::Null)
            }
            ("/", Val::Str(_) | Val::Host(PATH, _)) => {
                if !frame.scope.unit.imports_from("org.http4k") {
                    return None;
                }
                let mut kept = path_of(w, left, line)?;
                let (part, lens) = segment(right)?;
                let at = kept.paths.pop().unwrap_or_default();
                kept.paths.push(join(&at, &part));
                kept.vals.extend(lens);
                Some(Val::Host(PATH, w.keep(kept)))
            }
            ("meta", _) => {
                let kept = path_of(w, left, line)?;
                let k = w.keep(kept);
                w.reads.push(Reading::new());
                vm.invoke_on(w, right, Val::Host(META, k), Vec::new());
                // What it states is kept with the path until a handler is bound.
                let told = w.reads.pop().unwrap_or_default();
                w.told.insert(k, told);
                w.kept[k].node = k;
                w.kept[k].flag = true;
                Some(Val::Host(PATH, k))
            }
            ("bind" | "bindContract", _) => bind(w, vm, frame, (left, right), line),
            ("to", Val::Host(PATH, k)) => {
                let kept = w.kept[*k].clone();
                Some(finish(w, vm, frame, kept, right, line))
            }
            ("to", Val::Sym(_)) if frame.scope.unit.imports_from("org.http4k") => {
                let method = method_of(left)?;
                let handler = right.is_fn() || matches!(right, Val::Host(BEHIND, _));
                handler.then(|| {
                    let kept = Kept {
                        methods: vec![method],
                        vals: vec![right.clone()],
                        line,
                        ..Kept::default()
                    };
                    Val::Host(PAIR, w.keep(kept))
                })
            }
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if let Some(Val::Host(kind, id)) = c.recv {
            return match *kind {
                APP => match c.name {
                    "withFilter" => {
                        let guard = filter_guard(w, vm, c.arg(0)?)?;
                        w.guard(*id, guard);
                        c.recv.cloned()
                    }
                    "asServer" | "start" | "withBasePath" | "withHostPattern" | "asPolyServer" => {
                        c.recv.cloned()
                    }
                    _ => None,
                },
                REQ => request(w, c),
                META => meta(w, c),
                _ => None,
            };
        }
        if !frame.scope.unit.imports_from("org.http4k") {
            return None;
        }
        if let Some(v) = lens_call(w, vm, frame, c) {
            return Some(v);
        }
        // `MultipartFormBody.from(request)`
        if c.name == "from" && is_static(c, &["MultipartFormBody"]) {
            return Some(w.uploads());
        }
        match c.name {
            "routes" => {
                let id = match contract_around(frame) {
                    Some(id) if c.recv.is_none() => id,
                    _ => w.node(APP, Origin::Made),
                };
                let mut any = false;
                for (_, v) in c.args {
                    for child in hosts_in(v, APP) {
                        any = true;
                        w.mount(child, id, Some(String::new()), Vec::new());
                    }
                    for k in hosts_in(v, PAIR) {
                        any = true;
                        let mut kept = w.kept[k].clone();
                        let handler = kept.vals.pop().unwrap_or(Val::Unknown);
                        let line = kept.line;
                        let made = finish(w, vm, frame, kept, &handler, line);
                        for child in hosts_in(&made, APP) {
                            w.mount(child, id, Some(String::new()), Vec::new());
                        }
                    }
                }
                any.then_some(Val::Host(APP, id))
            }
            "contract" if c.recv.is_none() => {
                let id = w.node(APP, Origin::Made);
                let first = w.kept.len();
                vm.invoke_on(w, c.last()?, Val::Host(CONTRACT, id), Vec::new());
                for k in first..w.kept.len() {
                    // The document the contract serves about itself.
                    if w.kept[k].node == id && !w.kept[k].flag && w.kept[k].paths.is_empty() {
                        if let Some(path) = w.kept[k].text.clone() {
                            let mut route =
                                route(w.op(id, "GET", &path, frame, c.line), &Val::Unknown);
                            route.login = Some(Login::Open);
                            let schema = serde_json::json!({"type": "object"});
                            route.reading.reply(Some(200), Some(JSON), Some(schema));
                            w.route(id, route);
                        }
                    }
                }
                Some(Val::Host(APP, id))
            }
            // `filter.then(routes(...))`
            "then" => {
                let next = c.arg(0)?;
                if hosts_in(next, APP).is_empty() {
                    // A filter before one handler.
                    if !next.is_fn() && !matches!(next, Val::Host(BEHIND, _)) {
                        return None;
                    }
                    let Some(guard) = c.recv.and_then(|f| filter_guard(w, vm, f)) else {
                        return Some(next.clone());
                    };
                    let node = w.node(APP, Origin::Orphan);
                    w.guard(node, guard);
                    let k = w.keep(Kept {
                        node,
                        vals: vec![next.clone()],
                        ..Kept::default()
                    });
                    return Some(Val::Host(BEHIND, k));
                }
                let guard = c.recv.and_then(|f| filter_guard(w, vm, f));
                let id = w.node(APP, Origin::Made);
                for child in hosts_in(next, APP) {
                    w.mount(child, id, Some(String::new()), Vec::new());
                }
                if let Some(guard) = guard {
                    w.guard(id, guard);
                }
                Some(Val::Host(APP, id))
            }
            _ => None,
        }
    }
}

fn contract_around(frame: &Frame) -> Option<usize> {
    frame
        .host()
        .filter(|(kind, _)| *kind == CONTRACT)
        .map(|(_, id)| id)
}

/// The path on the left of `bind`, `/` or `meta`.
fn path_of(w: &Web<'_>, left: &Val, line: u32) -> Option<Kept> {
    match left {
        Val::Str(s) => Some(Kept {
            paths: vec![s.clone()],
            line,
            ..Kept::default()
        }),
        Val::Host(PATH, k) => Some(w.kept[*k].clone()),
        _ => None,
    }
}

/// A segment of a contract's path: text or a path lens.
fn segment(val: &Val) -> Option<(String, Option<Val>)> {
    match val {
        Val::Str(s) => Some((s.clone(), None)),
        _ => {
            let lens = lens(val)?;
            Some((format!("{{{}}}", lens.name), Some(val.clone())))
        }
    }
}

fn bind(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    (left, right): (&Val, &Val),
    line: u32,
) -> Option<Val> {
    if !frame.scope.unit.imports_from("org.http4k") {
        return None;
    }
    let Some(mut kept) = path_of(w, left, line) else {
        // A method on the left: `GET bind handler`; other values are paths that
        // are only known at run time.
        if let Some(method) = method_of(left) {
            let kept = Kept {
                paths: vec![String::new()],
                methods: vec![method],
                line,
                ..Kept::default()
            };
            return Some(finish(w, vm, frame, kept, right, line));
        }
        let file = frame.file();
        w.need(
            &file,
            line,
            "bind",
            "The path of this route is worked out at run time.",
        );
        for child in hosts_in(right, APP) {
            w.nodes[child].origin = Origin::Orphan;
        }
        return Some(Val::Unknown);
    };
    if let Some(method) = method_of(right).filter(|_| matches!(right, Val::Sym(_))) {
        kept.methods = vec![method];
        return Some(Val::Host(PATH, w.keep(kept)));
    }
    let nested = hosts_in(right, APP);
    if !nested.is_empty() {
        let id = w.node(APP, Origin::Made);
        for child in nested {
            w.mount(child, id, kept.paths.first().cloned(), Vec::new());
        }
        return Some(Val::Host(APP, id));
    }
    if let Val::Sym(s) = right {
        if s.is_call && matches!(s.name.as_str(), "static" | "singlePageApp") {
            let node = w.node(APP, Origin::Made);
            let prefix = kept.paths.first().cloned().unwrap_or_default();
            files(w, Spot { frame, node, line }, &prefix);
            return Some(Val::Host(APP, node));
        }
    }
    kept.methods = vec!["ANY".to_owned()];
    Some(finish(w, vm, frame, kept, right, line))
}

/// Bind a handler: a router with one route.
fn finish(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    kept: Kept,
    handler: &Val,
    line: u32,
) -> Val {
    let id = w.node(APP, Origin::Made);
    let given = vec![(None, Val::Host(REQ, 0))];
    let mut handler = handler.clone();
    let mut guards = Vec::new();
    while let Val::Host(BEHIND, k) = handler {
        guards.extend(w.guards_of(w.kept[k].node));
        handler = w.kept[k].vals.first().cloned().unwrap_or(Val::Unknown);
    }
    let handler = &handler;
    // A contract's handler first takes the values of its path.
    let lenses: Vec<Lens> = kept.vals.iter().filter_map(lens).collect();
    let mut target = handler.clone();
    if !lenses.is_empty() {
        let args = lenses
            .iter()
            .map(|l| (None, Val::Typed(l.ty.clone())))
            .collect();
        target = vm.invoke(w, handler, args);
    }
    let (mut reading, val) = w.handle(vm, &target, None, given);
    for l in &lenses {
        let schema = w.schemas.of(&l.ty);
        reading.param(Place::Path, &l.name, schema, true);
    }
    for reply in answers(&w.schemas, vm, &val, STYLE) {
        reading.answer(reply);
    }
    let mut summary = None;
    if kept.flag {
        summary.clone_from(&kept.text);
        if let Some(told) = w.told.remove(&kept.node) {
            merge(&mut reading, told);
        }
    }
    let method = kept
        .methods
        .first()
        .cloned()
        .unwrap_or_else(|| "ANY".to_owned());
    let path = kept.paths.first().cloned().unwrap_or_default();
    let mut route = route(w.op(id, &method, &path, frame, line), handler);
    route.op.summary = summary;
    route.reading = reading;
    route.login = kept.login;
    route.guards = guards;
    w.route(id, route);
    Val::Host(APP, id)
}

/// What a contract states comes before what its code shows.
fn merge(reading: &mut Reading, told: Reading) {
    for r in told.replies {
        let known = |x: &Reply| x.status == r.status && x.schema.is_none();
        reading.replies.retain(|x| !known(x));
        if !reading.replies.iter().any(|x| x.status == r.status) {
            reading.replies.push(r);
        }
    }
    for p in told.params {
        reading.param(p.place, &p.name, p.schema, p.required);
    }
    if reading.bodies.is_empty() {
        for b in told.bodies {
            reading.body(&b.mime, b.schema, true);
        }
    }
}

/// `returning`, `receiving` and `queries` of a contract route.
fn meta(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    match c.name {
        "returning" => {
            let mut status = None;
            let mut schema = None;
            for v in c.args.iter().flat_map(|(_, v)| v.items()) {
                if let Some(s) = status_of(&v) {
                    status = Some(s);
                    continue;
                }
                // `lens to example`
                if let Some(l) = lens(&v) {
                    schema = Some((l.mime.clone(), w.schemas.of(&l.ty)));
                }
            }
            let now = w.now()?;
            match schema {
                Some((mime, schema)) => now.reply(status.or(Some(200)), Some(&mime), Some(schema)),
                None => now.reply(status.or(Some(200)), None, None),
            }
        }
        "receiving" => {
            let l = c
                .args
                .iter()
                .flat_map(|(_, v)| v.items())
                .find_map(|v| lens(&v))?;
            let schema = w.schemas.of(&l.ty);
            w.now()?.body(&l.mime, schema, true);
        }
        "queries" | "headers" | "cookies" => {
            for v in c.args.iter().flat_map(|(_, v)| v.items()) {
                if let Some(l) = lens(&v) {
                    read_lens(w, &l);
                }
            }
        }
        "produces" | "consumes" | "markAsDeprecated" => {}
        _ => return None,
    }
    Some(Val::Null)
}

/// What a lens such as `Query.int().required("page")` reads.
struct Lens {
    /// `None` for the body.
    place: Option<Place>,
    name: String,
    ty: Type,
    required: bool,
    mime: String,
    form: bool,
    /// The fields of a form.
    fields: Vec<Lens>,
}

fn chain(val: &Val) -> Vec<std::rc::Rc<Sym>> {
    let mut out = Vec::new();
    let mut at = Some(val.clone());
    while let Some(Val::Sym(s)) = at {
        at = s.recv.clone();
        out.push(s);
    }
    out.reverse();
    out
}

fn lens(val: &Val) -> Option<Lens> {
    let links = chain(val);
    let owner = links.first().filter(|s| !s.is_call)?;
    let place = match owner.name.as_str() {
        "Path" => Some(Place::Path),
        "Query" => Some(Place::Query),
        "Header" => Some(Place::Header),
        "Cookies" | "Cookie" => Some(Place::Cookie),
        "Body" | "FormField" | "MultipartFormField" | "MultipartFormFile" | "Jackson" | "Json" => {
            None
        }
        _ => return None,
    };
    let mut out = Lens {
        place,
        name: String::new(),
        ty: Type::plain(if place.is_some() { "String" } else { "" }),
        required: true,
        mime: JSON.to_owned(),
        form: owner.name.contains("Form"),
        fields: Vec::new(),
    };
    if out.form {
        let file = owner.name == "MultipartFormFile";
        out.ty = Type::plain(if file { "MultipartFile" } else { "String" });
    }
    for link in &links[1..] {
        match link.name.as_str() {
            "int" => out.ty = Type::plain("int"),
            "long" => out.ty = Type::plain("long"),
            "double" => out.ty = Type::plain("double"),
            "float" => out.ty = Type::plain("float"),
            "boolean" => out.ty = Type::plain("boolean"),
            "uuid" => out.ty = Type::plain("UUID"),
            "localDate" => out.ty = Type::plain("LocalDate"),
            "dateTime" | "instant" | "zonedDateTime" | "offsetDateTime" => {
                out.ty = Type::plain("Instant");
            }
            "enum" | "value" | "auto" => {
                if let Some(ty) = link.types.first() {
                    out.ty = ty.clone();
                }
            }
            "json" => out.ty = Type::plain("JsonNode"),
            "string" if place.is_none() => {
                out.ty = Type::plain("String");
                out.mime = TEXT.to_owned();
                let given = link.args.first().and_then(|(_, v)| v.word());
                if let Some(m) = given.and_then(|m| mime_named(&m)) {
                    out.mime = m;
                }
            }
            "webForm" | "multipartForm" => {
                out.mime = if link.name == "webForm" {
                    FORM
                } else {
                    MULTIPART
                }
                .to_owned();
                out.fields = link.args.iter().filter_map(|(_, v)| lens(v)).collect();
            }
            "view" | "viewModel" => out.mime = HTML.to_owned(),
            "required" | "of" | "optional" | "defaulted" => {
                out.required = matches!(link.name.as_str(), "required" | "of");
                if let Some(name) = link.args.first().and_then(|(_, v)| header_name(v)) {
                    out.name = name;
                }
            }
            "multi" => out.ty = Type::array(out.ty),
            _ => {}
        }
    }
    if place.is_some() && out.name.is_empty() {
        return None;
    }
    Some(out)
}

/// Apply a lens to the request that is being read.
fn read_lens(w: &mut Web<'_>, l: &Lens) -> Val {
    match l.place {
        Some(place) => {
            let name = Val::str(&l.name);
            w.value(place, Some(&name), Some(&l.ty), l.required);
        }
        None if l.form => {
            let schema = w.schemas.of(&l.ty);
            if let Some(now) = w.now() {
                now.form_field(&l.name, schema, l.required);
            }
        }
        None if !l.fields.is_empty() => {
            for field in &l.fields {
                read_lens(w, field);
            }
            if let Some(now) = w.now().filter(|_| l.mime == MULTIPART) {
                now.form();
            }
        }
        None => return w.typed_body(&l.mime, &l.ty, true),
    }
    Val::Typed(l.ty.clone())
}

/// `orderLens(request)` and `Lenses.order.extract(request)`.
fn lens_call(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
    if !matches!(c.arg(0), Some(Val::Host(REQ, _))) {
        return None;
    }
    let on = match (c.recv, c.name) {
        (Some(r), "extract" | "invoke" | "get") => r.clone(),
        (Some(r @ (Val::Obj(_) | Val::Type(_))), name) => vm.member(w, r, name, c.line),
        (Some(_), _) => return None,
        (None, name) => vm.named(w, frame, name),
    };
    let l = lens(&on)?;
    Some(read_lens(w, &l))
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    let list = list_of_text();
    Some(match c.name {
        "path" => w.value(Place::Path, first, None, true),
        "query" => w.value(Place::Query, first, None, false),
        "queries" => w.value(Place::Query, first, Some(&list), false),
        "header" => w.value(Place::Header, first, None, false),
        "headerValues" => w.value(Place::Header, first, None, false),
        "cookie" => w.value(Place::Cookie, first, None, false),
        "bodyString" => w.raw_body(),
        "form" => {
            first?;
            w.form_value(first, None)
        }
        _ => return None,
    })
}

/// The login a filter asks for.
fn filter_guard(w: &mut Web<'_>, vm: &Vm<'_>, filter: &Val) -> Option<Guard> {
    if let Some(login) = security(filter) {
        return Some(Guard::login(login));
    }
    // `Filter { next -> { request -> ... } }`
    let next = match filter {
        Val::Sym(s) if s.name == "Filter" => s.args.first().map(|(_, v)| v.clone())?,
        Val::Fn(_) => filter.clone(),
        _ => return None,
    };
    let inner = vm.invoke(w, &next, vec![(None, Val::Unknown)]);
    if !inner.is_fn() {
        return None;
    }
    let (mut reading, val) = w.handle(vm, &inner, None, vec![(None, Val::Host(REQ, 0))]);
    for reply in answers(&w.schemas, vm, &val, STYLE) {
        // Only what it answers itself; the rest comes from the next handler.
        if reply.status.is_some_and(|s| s >= 300) {
            reading.answer(reply);
        }
    }
    let guard = Guard::read(reading, None);
    guard.matters().then_some(guard)
}

fn security(val: &Val) -> Option<Login> {
    // One route lifts the login of its contract.
    let open = match val {
        Val::Sym(s) => s.name.rsplit('.').next() == Some("NoSecurity"),
        Val::Type(t) => t.simple() == "NoSecurity",
        _ => false,
    };
    if open {
        return Some(Login::Open);
    }
    let links = chain(val);
    let last = links.iter().rev().find(|s| s.is_call)?;
    let of_lens = |s: &Sym| {
        s.args
            .iter()
            .find_map(|(_, v)| lens(v))
            .map(|l| match l.place {
                Some(Place::Query) => Scheme::Query(l.name),
                Some(Place::Cookie) => Scheme::Cookie(l.name),
                _ => Scheme::Header(l.name),
            })
    };
    Some(match last.name.as_str() {
        "BearerAuth"
        | "BearerAuthSecurity"
        | "OAuthSecurity"
        | "AuthCodeOAuthSecurity"
        | "ClientCredentialsOAuthSecurity"
        | "OpenIdConnectSecurity" => Login::Need(vec![Scheme::Bearer]),
        "BasicAuth" | "BasicAuthSecurity" | "DigestAuth" => Login::Need(vec![Scheme::Basic]),
        "ApiKeyAuth" | "ApiKeySecurity" => Login::Need(of_lens(last).into_iter().collect()),
        // `filter.then(filter)`
        "then" => {
            let inner = last.args.first().and_then(|(_, v)| security(v));
            return inner.or_else(|| last.recv.as_ref().and_then(security));
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn bound_routes_lenses_and_filters() {
        let api = java(&[(
            "src/main/kotlin/a/App.kt",
            r#"
package a

import org.http4k.core.*
import org.http4k.core.Method.*
import org.http4k.core.Status.Companion.CREATED
import org.http4k.core.Status.Companion.NOT_FOUND
import org.http4k.core.Status.Companion.OK
import org.http4k.filter.ServerFilters
import org.http4k.format.Jackson.auto
import org.http4k.lens.*
import org.http4k.routing.*

data class Boat(val id: Int, val name: String)

val boatLens = Body.auto<Boat>().toLens()
val pageLens = Query.int().optional("page")

fun create(): HttpHandler = { req ->
    val boat = boatLens(req)
    Response(CREATED).with(boatLens of boat)
}

val api = routes(
    "/boats" bind routes(
        "/" bind GET to { req -> pageLens(req); Response(OK).body("x") },
        "/" bind POST to create(),
        "/{id:.*}" bind GET to { req: Request ->
            val id = req.path("id")
            if (id == null) Response(NOT_FOUND) else Response(OK).with(boatLens of Boat(1, "x"))
        }
    )
)

val app = ServerFilters.BearerAuth("token").then(api)
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["GET /boats", "GET /boats/{id}", "POST /boats"]
        );
        assert_eq!(params(api.op("GET /boats")), ["query page integer"]);
        let post = api.op("POST /boats");
        assert_eq!(body(post), "application/json Boat!");
        assert_eq!(statuses(post), ["201 application/json Boat"]);
        assert_eq!(auth(post), "bearer");
        assert_eq!(
            statuses(api.op("GET /boats/{id}")),
            ["200 application/json Boat", "404"]
        );
    }

    #[test]
    fn contract_routes_take_their_path_from_lenses() {
        let api = java(&[(
            "src/main/kotlin/a/Contract.kt",
            r#"
package a

import org.http4k.contract.*
import org.http4k.contract.security.ApiKeySecurity
import org.http4k.core.*
import org.http4k.core.Method.GET
import org.http4k.core.Status.Companion.OK
import org.http4k.lens.*
import org.http4k.routing.*

fun echo(): ContractRoute {
    fun handler(age: Int, tail: String): HttpHandler = { req -> Response(OK).body("x") }
    return "/echo" / Path.int().of("age") / "again" meta {
        summary = "echoes"
        queries += Query.string().required("name")
    } bindContract GET to { age, _ -> handler(age, "") }
}

val app = "/v1" bind contract {
    descriptionPath = "/docs.json"
    security = ApiKeySecurity(Header.required("X-Api-Key"), { true })
    routes += echo()
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            ["GET /v1/docs.json", "GET /v1/echo/{age}/again"]
        );
        let echo = api.op("GET /v1/echo/{age}/again");
        assert_eq!(params(echo), ["path age integer!", "query name string!"]);
        assert_eq!(auth(echo), "header X-Api-Key");
        assert_eq!(echo.summary.as_deref(), Some("echoes"));
    }
}
