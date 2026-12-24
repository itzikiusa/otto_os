//! Giraffe: routes and handlers joined with `>=>`, and its endpoint routing.

use std::collections::HashSet;

use serde_json::json;

use super::fsharp::*;
use super::http::{host_of, overlay, scheme_name, stated_reply, template, CTX, STYLE};
use super::minimal::APP;
use crate::langs::oo::annotated::object_params;
use crate::langs::oo::common::regex_path;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{untold, BINARY, FORM, JSON, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{text, Dialect, Kept, Login, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::model::Place;

const NAME: &str = "giraffe";
const XML: &str = "application/xml";
/// Stands for an endpoint while its settings run; `Kept.login` is what they say.
const SETTINGS: &str = "giraffe.settings";
/// Kind of the note that holds the method of the route being read.
const METHOD: &str = "giraffe.method";

pub(crate) struct Giraffe;

fn uses(frame: &Frame) -> bool {
    let unit = &frame.scope.unit;
    unit.is_fsharp() && (unit.imports_from("Giraffe") || unit.imports_from("Saturn"))
}

/// The status a function of `Successful` and its neighbours sends.
fn status_word(name: &str) -> Option<i64> {
    let word: String = name.chars().filter(char::is_ascii_alphabetic).collect();
    Some(match word.to_ascii_lowercase().as_str() {
        "continue" => 100,
        "switchingproto" => 101,
        "ok" => 200,
        "created" => 201,
        "accepted" => 202,
        "nocontent" => 204,
        "badrequest" => 400,
        "unauthorized" => 401,
        "forbidden" => 403,
        "notfound" => 404,
        "methodnotallowed" => 405,
        "notacceptable" => 406,
        "conflict" => 409,
        "gone" => 410,
        "unsupportedmediatype" => 415,
        "unprocessableentity" => 422,
        "preconditionrequired" => 428,
        "toomanyrequests" => 429,
        "internalerror" => 500,
        "notimplemented" => 501,
        "badgateway" => 502,
        "serviceunavailable" => 503,
        "gatewaytimeout" => 504,
        "invalidhttpversion" => 505,
        _ => return None,
    })
}

/// How this reader calls a function of the library, by its module and name.
pub(crate) fn known(owner: &str, name: &str) -> Option<String> {
    match owner {
        "Successful" | "RequestErrors" | "ServerErrors" | "Intermediate" => {
            let status = status_word(name)?;
            // `OK value` answers with a value, `ok handler` with a handler.
            let upper = name.starts_with(char::is_uppercase);
            Some(format!(
                "status:{status}:{}",
                if upper { "value" } else { "handler" }
            ))
        }
        ""
        | "Giraffe"
        | "Core"
        | "Routing"
        | "HttpHandlers"
        | "EndpointRouting"
        | "Routers"
        | "Auth"
        | "ModelBinding"
        | "HttpStatusCodeHandlers" => arity(name).map(|_| name.to_owned()),
        _ => None,
    }
}

/// How many arguments a function takes before it is a handler.
fn arity(name: &str) -> Option<usize> {
    if let Some(rest) = name.strip_prefix("status:") {
        return Some(match rest {
            "204:value" => 0,
            "401:value" | "401:handler" => 3,
            _ => 1,
        });
    }
    Some(match name {
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "TRACE" | "CONNECT"
        | "GET_HEAD" | "clearResponse" => 0,
        "text"
        | "json"
        | "jsonChunked"
        | "xml"
        | "htmlView"
        | "htmlString"
        | "htmlFile"
        | "negotiate"
        | "setStatusCode"
        | "setBodyFromString"
        | "setBody"
        | "setContentType"
        | "bindJson"
        | "bindXml"
        | "warbler"
        | "handleContext"
        | "requiresAuthentication"
        | "challenge"
        | "signOut"
        | "route"
        | "routeCi"
        | "routex"
        | "routeCix"
        | "routeStartsWith"
        | "routeStartsWithCi"
        | "choose"
        | "mustAccept"
        | "addOpenApiSimple" => 1,
        "setHttpHeader"
        | "redirectTo"
        | "bindForm"
        | "bindQuery"
        | "bindModel"
        | "tryBindJson"
        | "routef"
        | "routeCif"
        | "routexp"
        | "routeBind"
        | "routeCiBind"
        | "subRoute"
        | "subRouteCi"
        | "subRoutef"
        | "requiresRole"
        | "requiresRoleOf"
        | "authorizeByPolicyName"
        | "authorizeByPolicy"
        | "authorizeUser"
        | "authorizeRequest"
        | "validateModel"
        | "compose"
        | "applyBefore"
        | "applyAfter"
        | "configureEndpoint"
        | "addMetadata"
        | "addOpenApi" => 2,
        "tryBindForm" | "tryBindQuery" | "evaluateUserPolicy" | "streamFile" => 3,
        "streamData" => 4,
        _ => return None,
    })
}

fn methods_of(name: &str) -> Option<Vec<String>> {
    Some(match name {
        "GET_HEAD" => vec!["GET".to_owned(), "HEAD".to_owned()],
        "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD" | "OPTIONS" | "TRACE" | "CONNECT" => {
            vec![name.to_owned()]
        }
        _ => return None,
    })
}

impl Dialect for Giraffe {
    fn packages(&self) -> &[&str] {
        &["Giraffe"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "UseGiraffe",
            "MapGiraffeEndpoints",
            "route",
            "routeCi",
            "routex",
            "routeCix",
            "routef",
            "routeCif",
            "routexp",
            "routeBind",
            "routeCiBind",
            "subRoute",
            "subRouteCi",
            "subRoutef",
        ]
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        line: u32,
    ) -> Option<Val> {
        (op == ">=>").then(|| part(w, frame, line, "compose", vec![left.clone(), right.clone()]))
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv {
            Some(Val::Host(NEXT, k)) if c.name == "invoke" => {
                if w.now().is_some() {
                    go_on(w, vm, frame, *k);
                }
                return Some(Val::Null);
            }
            Some(on @ Val::Host(PART, _)) if c.name == "invoke" && uses(frame) => {
                // Outside of a request it is the routes that matter.
                if w.now().is_none() {
                    return Some(on.clone());
                }
                let next = c.arg(0).cloned();
                let list: Vec<Val> = [Some(on.clone()), next].into_iter().flatten().collect();
                proceed(w, vm, frame, &list);
                return Some(Val::Null);
            }
            Some(Val::Host(SETTINGS, k)) => {
                match c.name {
                    "RequireAuthorization" => w.kept[*k].login = Some(Login::Need(Vec::new())),
                    "AllowAnonymous" => w.kept[*k].login = Some(Login::Open),
                    _ => {}
                }
                return Some(Val::Host(SETTINGS, *k));
            }
            Some(recv) if matches!(c.name, "UseGiraffe" | "MapGiraffeEndpoints") => {
                let node = application(w, Some(recv));
                let endpoints = c.name != "UseGiraffe" || matches!(c.arg(0), Some(Val::List(_)));
                mount(w, vm, frame, (node, endpoints), c.arg(0)?);
                return Some(recv.clone());
            }
            Some(recv @ Val::Host(APP, _)) if c.name == "UseGiraffeErrorHandler" => {
                return Some(recv.clone());
            }
            Some(recv) if uses(frame) && matches!(host_of(recv), Some((CTX, _))) => {
                return context(w, vm, c);
            }
            _ => {}
        }
        if !uses(frame) {
            return None;
        }
        let name = known(owner_of(c.recv)?, c.name)?;
        library(w, vm, frame, c, &name)
    }
}

/// A call of a function of the library, perhaps with the request at its end.
fn library(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, name: &str) -> Option<Val> {
    let mut args: Vec<Val> = c.args.iter().map(|(_, v)| v.clone()).collect();
    let mut needed = arity(name)?;
    // With endpoint routing a method has a list and a route its handler.
    let endpoint = (needed == 0 && args.len() == 1)
        || (matches!(name, "route" | "routeCi") && args.len() == 2);
    needed += usize::from(endpoint);
    if args.len() < needed || args.len() == needed + 1 {
        return Some(waiting(c));
    }
    let rest = args.split_off(needed);
    args.extend(c.types.first().cloned().map(Val::Type));
    let made = part(w, frame, c.line, name, args);
    let Some(next) = rest.into_iter().next() else {
        return Some(made);
    };
    if w.now().is_none() {
        return Some(made);
    }
    proceed(w, vm, frame, &[made, next]);
    Some(Val::Null)
}

// ---- routes ----

/// Find the routes in what an application is given.
pub(crate) fn mount(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    frame: &Frame,
    (app, endpoints): (usize, bool),
    given: &Val,
) {
    // Branches that end in the same application say the same.
    if let Val::Host(PART, k) = given {
        if !w.done.insert(format!("giraffe {k} {app}")) {
            return;
        }
    }
    let node = w.node(NAME, Origin::Made);
    w.mount(node, app, Some(String::new()), Vec::new());
    let walk = Walk {
        vm,
        frame,
        node,
        endpoints,
    };
    walk.go(w, given, &[], State::default());
}

#[derive(Clone, Default)]
struct State {
    path: String,
    /// A whole path was given, not only the start of one.
    full: bool,
    /// A part of the path is worked out at run time.
    unclear: bool,
    methods: Option<Vec<String>>,
    chain: Vec<Val>,
    params: Vec<(String, &'static str)>,
    login: Option<Login>,
    file: String,
    line: u32,
    /// Types stated for the documentation: of the body, and of each reply.
    body: Option<Type>,
    replies: Vec<(i64, Option<Type>)>,
}

struct Walk<'a, 'p> {
    vm: &'a Vm<'p>,
    frame: &'a Frame,
    node: usize,
    endpoints: bool,
}

impl Walk<'_, '_> {
    /// Follow a handler; `rest` is what comes after it.
    fn go(&self, w: &mut Web<'_>, h: &Val, rest: &[Val], mut st: State) {
        if spent() {
            return;
        }
        // One route that answers in several ways.
        if matches!(h, Val::Any(_)) && st.full && !holds_routes(w, h) {
            st.chain.push(h.clone());
            self.on(w, rest, st);
            return;
        }
        if let Val::List(list) | Val::Any(list) = h {
            for item in list {
                self.go(w, item, rest, st.clone());
            }
            return;
        }
        reached(w, h);
        let Some(p) = view(w, h, known) else {
            // A function may hand the request on to routes.
            if !st.full {
                if let Some(inner) = self.routes_in(w, h) {
                    self.go(w, &inner, rest, st);
                    return;
                }
            }
            st.chain.push(h.clone());
            self.on(w, rest, st);
            return;
        };
        if !p.file.is_empty() {
            st.file.clone_from(&p.file);
            st.line = p.line;
        }
        if let Some(methods) = methods_of(&p.name) {
            st.methods = Some(match st.methods.take() {
                Some(known) => methods.into_iter().filter(|m| known.contains(m)).collect(),
                None => methods,
            });
            match p.args.first() {
                Some(list) => self.go(w, list, rest, st),
                None => self.on(w, rest, st),
            }
            return;
        }
        match p.name.as_str() {
            "compose" => {
                let mut more = vec![p.arg(1)];
                more.extend(rest.iter().cloned());
                self.go(w, &p.arg(0), &more, st);
            }
            "choose" => match p.arg(0) {
                list @ (Val::List(_) | Val::Any(_)) => self.go(w, &list, rest, st),
                _ => w.need(
                    &p.file,
                    p.line,
                    "choose",
                    "The list of routes is worked out at run time.",
                ),
            },
            "warbler" => {
                let f = p.arg(0);
                let pair = vec![Val::Unknown, Val::Host(CTX, 0)];
                let args = match names_for(&f, 2) {
                    Some(_) => pair,
                    None => vec![Val::List(pair)],
                };
                let inner = self.vm.give(w, self.frame, &f, plain(args));
                self.go(w, &inner, rest, st);
            }
            "applyBefore" => {
                st.chain.push(p.arg(0));
                self.go(w, &p.arg(1), rest, st);
            }
            "applyAfter" => {
                let mut more = vec![p.arg(0)];
                more.extend(rest.iter().cloned());
                self.go(w, &p.arg(1), &more, st);
            }
            "configureEndpoint" => {
                let k = w.keep(Kept::default());
                let settings = vec![Val::Host(SETTINGS, k)];
                self.vm.give(w, self.frame, &p.arg(0), plain(settings));
                st.login = w.kept[k].login.clone().or(st.login);
                self.go(w, &p.arg(1), rest, st);
            }
            "addMetadata" => self.go(w, &p.arg(1), rest, st),
            "addOpenApi" => {
                documented(&p.arg(0), &mut st);
                self.go(w, &p.arg(1), rest, st);
            }
            "addOpenApiSimple" => self.go(w, &p.arg(0), rest, st),
            name if is_route(name) => self.path(w, &p, rest, st),
            _ => {
                st.chain.push(h.clone());
                self.on(w, rest, st);
            }
        }
    }

    fn on(&self, w: &mut Web<'_>, rest: &[Val], st: State) {
        match rest.split_first() {
            Some((next, rest)) => self.go(w, next, rest, st),
            None => self.emit(w, st),
        }
    }

    /// The routes a function such as `fun next ctx -> choose [...] next ctx` uses.
    fn routes_in(&self, w: &mut Web<'_>, h: &Val) -> Option<Val> {
        if !matches!(h, Val::Fn(_)) {
            return None;
        }
        let k = w.keep(Kept::default());
        let args = vec![Val::Host(NEXT, k), Val::Host(CTX, 0)];
        let got = self.vm.give(w, self.frame, h, plain(args));
        holds_routes(w, &got).then_some(got)
    }

    /// A piece that looks at the path.
    fn path(&self, w: &mut Web<'_>, p: &Part, rest: &[Val], mut st: State) {
        let Val::Str(raw) = p.arg(0) else {
            st.unclear = true;
            st.full |= p.name.starts_with("route");
            let has_handler = arity(&p.name) == Some(2) || p.args.len() > 1;
            if has_handler {
                self.go(w, &p.arg(1), rest, st);
            } else {
                self.on(w, rest, st);
            }
            return;
        };
        let handler = p.arg(1);
        match p.name.as_str() {
            "routeStartsWith" | "routeStartsWithCi" => self.on(w, rest, st),
            "route" | "routeCi" => {
                st.path.push_str(&raw);
                st.full = true;
                if p.args.len() > 1 {
                    self.go(w, &handler, rest, st);
                } else {
                    self.on(w, rest, st);
                }
            }
            "routex" | "routeCix" => match regex_path(&raw) {
                Some(path) => {
                    st.path.push_str(&path);
                    st.full = true;
                    self.on(w, rest, st);
                }
                None => unusual(w, p, &raw),
            },
            "routexp" => match regex_path(&raw) {
                Some(path) => {
                    st.path.push_str(&path);
                    st.full = true;
                    let bound = self
                        .vm
                        .give(w, self.frame, &handler, plain(vec![Val::Unknown]));
                    self.go(w, &bound, rest, st);
                }
                None => unusual(w, p, &raw),
            },
            "routeBind" | "routeCiBind" => {
                st.path.push_str(&raw);
                st.full = true;
                let ty = model(self.vm, p.ty.clone(), &handler);
                let given = ty.map_or(Val::Unknown, Val::Typed);
                let bound = self.vm.give(w, self.frame, &handler, plain(vec![given]));
                self.go(w, &bound, rest, st);
            }
            "subRoute" | "subRouteCi" => {
                st.path.push_str(&raw);
                self.go(w, &handler, rest, st);
            }
            _ => {
                let count = formatted(&raw).len() - 1;
                let action = view(w, &handler, known).filter(|a| a.name == "action");
                let taken = action
                    .as_ref()
                    .map_or_else(|| handler.clone(), |a| a.arg(0));
                let mut names = names_for(&taken, count).unwrap_or_default();
                if action.is_some() {
                    names = action_key(&taken).into_iter().collect();
                }
                let (path, types) = slots(&raw, &names);
                st.path.push_str(&path);
                st.full |= p.name != "subRoutef";
                let bound = match action {
                    // The key of a controller comes after the request.
                    Some(a) => {
                        let key = Val::Typed(Type::plain(types.first().map_or("String", |t| t.1)));
                        part(w, self.frame, a.line, "action", vec![a.arg(0), key])
                    }
                    None => {
                        let args = values_for(&handler, &types);
                        self.vm.give(w, self.frame, &handler, args)
                    }
                };
                reached(w, &bound);
                st.params.extend(types);
                self.go(w, &bound, rest, st);
            }
        }
    }

    fn emit(&self, w: &mut Web<'_>, mut st: State) {
        let own = st.chain.iter().any(|h| matches!(h, Val::Fn(_)));
        if st.unclear {
            let reason = "The path of this route is worked out at run time.";
            w.need(&st.file, st.line, "route", reason);
            return;
        }
        if !st.full {
            // The answer to everything no route takes is not an operation.
            if own && (st.methods.is_some() || !st.path.is_empty()) {
                let at = if st.path.is_empty() { "/" } else { &st.path };
                let text = format!("{} {at}", st.methods.unwrap_or_default().join(" "));
                let reason = "This handler answers every path below, not one route.";
                w.need(&st.file, st.line, text.trim(), reason);
            }
            return;
        }
        let mut path = if self.endpoints {
            template(&st.path)
        } else {
            st.path.clone()
        };
        if self.endpoints && path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
        let methods = st.methods.take().unwrap_or_else(|| vec!["ANY".to_owned()]);
        let frame = frame_in(self.vm, self.frame, &st.file);
        let handler = st.chain.iter().rev().find(|h| matches!(h, Val::Fn(_)));
        let handler = handler.cloned().unwrap_or(Val::Unknown);
        let from = w.route_count(self.node);
        add(
            w,
            (&frame, self.node, st.line),
            (&methods, &path),
            &handler,
            &mut |w, method| {
                let (mut reading, login) = collect(w, self.vm, &st.params, |w| {
                    w.keep(Kept {
                        text: Some(METHOD.to_owned()),
                        methods: vec![method.to_owned()],
                        ..Kept::default()
                    });
                    proceed(w, self.vm, &frame, &st.chain);
                });
                if let Some(ty) = &st.body {
                    reading.bodies.clear();
                    reading.body(JSON, w.schemas.of(ty), true);
                }
                let stated = st
                    .replies
                    .iter()
                    .map(|(status, ty)| stated_reply(w, *status, ty.as_ref(), None))
                    .collect();
                overlay(&mut reading.replies, stated);
                (reading, login)
            },
        );
        if let Some(login) = st.login {
            for route in w.routes_from(self.node, from) {
                route.login = Some(login.clone());
            }
        }
    }
}

fn is_route(name: &str) -> bool {
    name.starts_with("route") || name.starts_with("subRoute")
}

fn unusual(w: &mut Web<'_>, p: &Part, raw: &str) {
    let text = format!("{} \"{raw}\"", p.name);
    w.need(&p.file, p.line, &text, "The path is a regular expression.");
}

/// Whether a value has a route somewhere inside.
fn holds_routes(w: &Web<'_>, val: &Val) -> bool {
    let mut seen = HashSet::new();
    let mut todo = vec![val.clone()];
    while let Some(val) = todo.pop() {
        match &val {
            Val::List(list) | Val::Any(list) => todo.extend(list.iter().cloned()),
            Val::Host(PART, k) if seen.insert(*k) => {
                let Some(p) = view(w, &val, known) else {
                    continue;
                };
                if is_route(&p.name) {
                    return true;
                }
                todo.extend(p.args);
            }
            _ => {}
        }
    }
    false
}

/// The name a controller's action gives the key of its record.
fn action_key(f: &Val) -> Option<String> {
    let Val::Fn(f) = f else { return None };
    let name = &f.params().get(1)?.name;
    (name != "_" && !name.starts_with('$')).then(|| name.clone())
}

/// `OpenApiConfig(RequestBody(typeof<Order>), [| ResponseBody(typeof<Order>, statusCode = 201) |])`
fn documented(config: &Val, st: &mut State) {
    let Val::Sym(config) = config else { return };
    let stated = |v: &Val| match v {
        Val::Sym(s) if s.is_call => {
            let ty = s.args.iter().find_map(|(_, v)| match v {
                Val::Type(t) => Some(t.clone()),
                _ => None,
            });
            let status = s.args.iter().find_map(|(_, v)| status_of(v));
            Some((s.name.clone(), ty, status))
        }
        _ => None,
    };
    for (_, val) in &config.args {
        for item in val.items() {
            match stated(&item) {
                Some((name, ty, _)) if name == "RequestBody" => st.body = ty,
                Some((name, ty, status)) if name == "ResponseBody" => {
                    st.replies.push((status.unwrap_or(200), ty));
                }
                _ => {}
            }
        }
    }
}

// ---- handlers ----

/// Run what `next` stands for.
fn go_on(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, k: usize) {
    let rest = w.kept[k].vals.clone();
    let before = w.now().map(|now| now.go_on(None));
    proceed(w, vm, frame, &rest);
    if let Some(now) = w.now() {
        now.go_on(before);
    }
}

/// Run a chain of handlers for the request that is being read.
pub(crate) fn proceed(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, list: &[Val]) {
    if spent() {
        return;
    }
    let Some((h, rest)) = list.split_first() else {
        return;
    };
    match h {
        Val::Host(NEXT, k) => {
            go_on(w, vm, frame, *k);
        }
        Val::Any(several) => {
            ways(w, several, |w, one| {
                let chain: Vec<Val> = std::iter::once(one).chain(rest).cloned().collect();
                proceed(w, vm, frame, &chain);
            });
        }
        _ => match view(w, h, known) {
            Some(p) => handler(w, vm, frame, &p, rest),
            None if matches!(h, Val::Fn(_)) => {
                let k = w.keep(Kept {
                    vals: rest.to_vec(),
                    ..Kept::default()
                });
                run_with(w, vm, frame, h, vec![Val::Host(NEXT, k), Val::Host(CTX, 0)]);
            }
            None => {
                // The end of the chain has to answer; before it a handler that is
                // not known lets the request pass.
                if rest.is_empty() && !matches!(h, Val::Null) {
                    if let Some(now) = w.now() {
                        now.answer(untold(Some(200)));
                    }
                }
                proceed(w, vm, frame, rest);
            }
        },
    }
}

/// One handler of the library, then the `rest` when it goes on.
fn handler(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, p: &Part, rest: &[Val]) {
    let first = p.arg(0);
    // The function that gets what was bound is always the last argument.
    let last = p.args.last().cloned().unwrap_or(Val::Unknown);
    let with = |h: Val| -> Vec<Val> { std::iter::once(h).chain(rest.iter().cloned()).collect() };
    if let Some(status) = p.name.strip_prefix("status:") {
        let (code, kind) = status.split_once(':').unwrap_or((status, ""));
        if let Some(now) = w.now() {
            now.status(code.parse().ok());
        }
        match (kind, p.args.is_empty()) {
            ("value", true) => {
                if let Some(now) = w.now() {
                    now.send_nothing(200);
                }
            }
            ("value", false) => w.send_value(vm, &last, 200, Some(JSON)),
            _ => proceed(w, vm, frame, &with(last)),
        }
        return;
    }
    match p.name.as_str() {
        "compose" => {
            let mut list = vec![first, p.arg(1)];
            list.extend(rest.iter().cloned());
            proceed(w, vm, frame, &list);
        }
        "choose" => {
            let list = first.items();
            ways(w, &list, |w, one| proceed(w, vm, frame, &with(one.clone())));
        }
        "text" | "setBodyFromString" => w.send_value(vm, &first, 200, Some(TEXT)),
        "json" | "jsonChunked" | "negotiate" => w.send_value(vm, &first, 200, Some(JSON)),
        "xml" => w.send_value(vm, &first, 200, Some(XML)),
        "htmlView" | "htmlString" | "htmlFile" => send_html(w),
        "setBody" | "streamFile" | "streamData" => {
            if let Some(now) = w.now() {
                now.send(200, BINARY, json!({"type": "string", "format": "binary"}));
            }
        }
        "setStatusCode" => {
            let status = status_of(&first);
            if let Some(now) = w.now() {
                now.status(status);
            }
            proceed(w, vm, frame, rest);
        }
        "setContentType" | "setHttpHeader" => {
            let named = p.name == "setContentType"
                || first
                    .word()
                    .is_some_and(|n| n.eq_ignore_ascii_case("content-type"));
            if named {
                content_type(w, &last);
            }
            proceed(w, vm, frame, rest);
        }
        "redirectTo" => {
            let status = if matches!(first, Val::Bool(true)) {
                301
            } else {
                302
            };
            if let Some(now) = w.now() {
                now.status(Some(status));
                now.send_nothing(status);
            }
        }
        "handleContext" => run_with(w, vm, frame, &first, vec![Val::Host(CTX, 0)]),
        "warbler" => {
            let args = match names_for(&first, 2) {
                Some(_) => vec![Val::Unknown, Val::Host(CTX, 0)],
                None => vec![Val::Unknown],
            };
            let inner = vm.give(w, frame, &first, plain(args));
            proceed(w, vm, frame, &with(inner));
        }
        "bindJson" | "bindXml" | "bindForm" | "bindQuery" | "bindModel" | "tryBindJson"
        | "tryBindForm" | "tryBindQuery" => {
            if p.name.starts_with("try") {
                refused(
                    w,
                    vm,
                    frame,
                    &first,
                    vec![Val::Typed(Type::plain("String"))],
                );
            }
            let ty = model(vm, p.ty.clone(), &last);
            let given = bound(w, vm, &p.name, ty);
            let inner = vm.give(w, frame, &last, plain(vec![given]));
            proceed(w, vm, frame, &with(inner));
        }
        "validateModel" => {
            let inner = vm.give(w, frame, &first, plain(vec![last]));
            proceed(w, vm, frame, &with(inner));
        }
        "requiresAuthentication"
        | "requiresRole"
        | "requiresRoleOf"
        | "authorizeByPolicyName"
        | "authorizeByPolicy"
        | "authorizeUser"
        | "evaluateUserPolicy" => {
            let scheme = view(w, &last, known).filter(|h| h.name == "challenge");
            need_login(w, scheme.and_then(|h| scheme_name(&h.arg(0))));
            refused(w, vm, frame, &last, Vec::new());
            proceed(w, vm, frame, rest);
        }
        "authorizeRequest" => {
            // The test tells the credential, when it can be read.
            vm.give(w, frame, &first, plain(vec![Val::Host(CTX, 0)]));
            if w.now().is_some_and(|now| now.keys.is_empty()) {
                need_login(w, None);
            }
            refused(w, vm, frame, &last, Vec::new());
            proceed(w, vm, frame, rest);
        }
        // The login method decides between 401, 403 and a redirect.
        "challenge" => {
            if let Some(now) = w.now() {
                now.status(Some(401));
                now.send_nothing(401);
            }
        }
        "action" => {
            let mut args = vec![Val::Host(CTX, 0)];
            args.extend(p.args.iter().skip(1).cloned());
            let val = vm.give(w, frame, &first, plain(args));
            if w.now().is_some_and(|now| !now.all_sent()) {
                w.answer_with(vm, &val, STYLE);
            }
        }
        // Everything else lets the request pass.
        _ => proceed(w, vm, frame, rest),
    }
}

/// What a handler answers when it does not let a request pass.
fn refused(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, h: &Val, args: Vec<Val>) {
    if let Some(now) = w.now() {
        now.fork(true);
    }
    let inner = if args.is_empty() {
        h.clone()
    } else {
        vm.give(w, frame, h, plain(args))
    };
    proceed(w, vm, frame, &[inner]);
    if let Some(now) = w.now() {
        now.branch();
        now.join(false);
    }
}

/// Read a model from the request, and the value that stands for it.
fn bound(w: &mut Web<'_>, vm: &Vm<'_>, how: &str, ty: Option<Type>) -> Val {
    let Some(ty) = ty else {
        if !how.ends_with("Query") {
            w.raw_body();
        }
        return Val::Unknown;
    };
    let method = w
        .kept
        .iter()
        .rev()
        .find(|k| k.text.as_deref() == Some(METHOD));
    let is_get = method
        .is_some_and(|k| matches!(k.methods.first().map(String::as_str), Some("GET" | "HEAD")));
    let kind = how
        .trim_start_matches("try")
        .trim_start_matches("bind")
        .trim_start_matches("Bind");
    match kind {
        "Query" | "Model" if kind == "Query" || is_get => {
            if let Some(mut now) = w.reads.pop() {
                object_params(w, vm, &mut now, &ty, Some(Place::Query));
                w.reads.push(now);
            }
        }
        "Model" => {
            w.typed_body(JSON, &ty, true);
            w.typed_body(FORM, &ty, true);
        }
        "Form" => {
            w.typed_body(FORM, &ty, true);
        }
        "Xml" => {
            w.typed_body(XML, &ty, true);
        }
        _ => {
            w.typed_body(JSON, &ty, true);
        }
    }
    Val::Typed(ty)
}

/// What Giraffe adds to the request.
fn context(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    if matches!(c.name, "GetService" | "GetRequiredService") {
        let ty = c.types.first()?;
        return Some(vm.instance(w, ty));
    }
    w.now()?;
    let wanted = !c.name.starts_with("Try");
    let one = c.arg(0);
    Some(match c.name.trim_start_matches("Try") {
        name @ ("BindJsonAsync" | "BindXmlAsync" | "BindFormAsync" | "BindModelAsync"
        | "BindQueryString") => {
            let kind = name.trim_end_matches("Async").trim_end_matches("String");
            bound(w, vm, kind, c.types.first().cloned())
        }
        "GetQueryStringValue" => w.value(Place::Query, one, None, wanted),
        "GetRequestHeader" => w.value(Place::Header, one, None, wanted),
        "GetCookieValue" => w.value(Place::Cookie, one, None, wanted),
        "GetFormValue" => {
            if let (Some(Val::Str(name)), Some(now)) = (one, w.now()) {
                now.form_field(name, text(), wanted);
            }
            Val::Typed(Type::plain("String"))
        }
        "ReadBodyFromRequestAsync" | "ReadBodyBufferedFromRequestAsync" => w.raw_body(),
        "SetStatusCode" => {
            let status = one.and_then(status_of);
            w.now()?.status(status);
            Val::Null
        }
        "SetContentType" => {
            content_type(w, one?);
            Val::Null
        }
        "SetHttpHeader" => {
            let is_type = one
                .and_then(Val::word)
                .is_some_and(|n| n.eq_ignore_ascii_case("content-type"));
            if is_type {
                content_type(w, c.arg(1)?);
            }
            Val::Null
        }
        "WriteJsonAsync" | "WriteJsonChunkedAsync" | "NegotiateAsync" => {
            w.send_value(vm, one?, 200, Some(JSON));
            Val::Null
        }
        "WriteTextAsync" | "WriteStringAsync" => {
            w.send_value(vm, one?, 200, Some(TEXT));
            Val::Null
        }
        "WriteXmlAsync" => {
            w.send_value(vm, one?, 200, Some(XML));
            Val::Null
        }
        "WriteHtmlStringAsync" | "WriteHtmlViewAsync" | "WriteHtmlFileAsync" => {
            send_html(w);
            Val::Null
        }
        "WriteBytesAsync" | "WriteStreamAsync" | "WriteFileStreamAsync" | "StreamAsync" => {
            w.now()?
                .send(200, BINARY, json!({"type": "string", "format": "binary"}));
            Val::Null
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    const HOST: &str = "\nlet builder = WebApplication.CreateBuilder()\nlet app = builder.Build()\napp.UseGiraffe webApp\napp.Run()\n";

    fn api(source: &str) -> Api {
        dotnet(&[(
            "src/Program.fs",
            &format!("open Microsoft.AspNetCore.Builder\nopen Giraffe\n{source}{HOST}"),
        )])
    }

    #[test]
    fn routes_methods_and_prefixes() {
        let api = api(r#"
type Order = { Id: int; Note: string option }

let getOrder (id: int) : HttpHandler =
    fun next ctx ->
        task {
            if id = 0 then
                return! RequestErrors.NOT_FOUND "none" next ctx
            else
                return! json { Id = id; Note = None } next ctx
        }

let webApp =
    choose [
        GET >=> choose [
            route "/" >=> text "hello"
            routef "/orders/%i" getOrder
        ]
        subRoute "/admin"
            (requiresAuthentication (challenge "Bearer") >=> choose [
                POST >=> route "/orders" >=> bindJson<Order> (fun order -> Successful.CREATED order)
            ])
        setStatusCode 404 >=> text "Not Found"
    ]
"#);
        assert_eq!(
            api.lines(),
            ["GET /", "GET /orders/{id}", "POST /admin/orders"]
        );
        let one = api.op("GET /orders/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(
            statuses(one),
            ["200 application/json Order", "404 application/json string"]
        );
        let add = api.op("POST /admin/orders");
        assert_eq!(body(add), "application/json Order!");
        assert_eq!(statuses(add), ["201 application/json Order", "401"]);
        assert_eq!(auth(add), "unknown");
    }

    #[test]
    fn handlers_that_use_the_request() {
        let api = api(r#"
type Item = { Name: string }

let save : HttpHandler =
    fun (next: HttpFunc) (ctx: HttpContext) ->
        task {
            let! item = ctx.BindJsonAsync<Item>()
            let page = ctx.TryGetQueryStringValue "page"
            ctx.SetStatusCode 201
            return! ctx.WriteJsonAsync item
        }

let withKey : HttpHandler =
    fun next ctx ->
        match ctx.TryGetRequestHeader "X-Tenant" with
        | Some _ -> next ctx
        | None -> (setStatusCode 400 >=> text "no tenant") next ctx

let webApp = withKey >=> PUT >=> route "/items" >=> save
"#);
        assert_eq!(api.lines(), ["PUT /items"]);
        let op = api.op("PUT /items");
        assert_eq!(params(op), ["header X-Tenant string", "query page string"]);
        assert_eq!(body(op), "application/json Item!");
        assert_eq!(
            statuses(op),
            ["201 application/json Item", "400 text/plain string"]
        );
    }

    #[test]
    fn endpoint_routing_and_modules() {
        let api = dotnet(&[
            (
                "src/Orders.fs",
                "module Shop.Orders\nopen Giraffe\nopen Giraffe.EndpointRouting\n\nlet find (shop: string, id: int) : HttpHandler = text \"x\"\n\nlet endpoints =\n    [\n        GET [\n            route \"/\" (text \"all\")\n            routef \"/%s/%i\" find\n        ]\n        route \"/any\" (json 3)\n    ]\n",
            ),
            (
                "src/Program.fs",
                "module Shop.Program\nopen Microsoft.AspNetCore.Builder\nopen Giraffe\nopen Giraffe.EndpointRouting\n\nlet all = [ subRoute \"/orders\" Orders.endpoints ]\n\nlet configureApp (app: IApplicationBuilder) =\n    app.UseRouting().UseEndpoints(fun e -> e.MapGiraffeEndpoints(all)) |> ignore\n\n[<EntryPoint>]\nlet main args =\n    let app = WebApplication.CreateBuilder(args).Build()\n    configureApp app\n    app.Run()\n    0\n",
            ),
        ]);
        assert_eq!(
            api.lines(),
            ["ANY /orders/any", "GET /orders", "GET /orders/{shop}/{id}"]
        );
        let one = api.op("GET /orders/{shop}/{id}");
        assert_eq!(params(one), ["path id integer!", "path shop string!"]);
    }

    #[test]
    fn what_is_not_known_is_said() {
        let api = api("let prefix = System.Environment.GetEnvironmentVariable \"P\"\nlet unused = route \"/lost\" >=> text \"x\"\nlet webApp = GET >=> route (prefix + \"/x\") >=> text \"x\"\n");
        assert!(api.lines().is_empty());
        assert_eq!(api.needs().len(), 2);
    }
}
