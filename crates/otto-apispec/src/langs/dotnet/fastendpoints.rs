//! FastEndpoints: one class per endpoint, set up in `Configure()` or by
//! attributes.

use std::rc::Rc;

use serde_json::{json, Value};

use super::http::*;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::answers;
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Frame, Target, Val, Vm};
use crate::langs::oo::handler::{
    empty, mime_named, with_body, Reading, BINARY, FORM, JSON, MULTIPART, TEXT,
};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::Program;
use crate::langs::oo::room::Inside;
use crate::langs::oo::routes::{join, text, Dialect, Kept, Login, Origin, Web};
use crate::langs::oo::schema::{is_file, is_simple, problem};
use crate::langs::oo::status::{status_named, status_of};
use crate::model::Place;

const NAME: &str = "fastendpoints";
/// The endpoint or group being set up, in `Web.kept`.
const DEF: &str = "fast.definition";
const SEND: &str = "fast.send";
const PARENTS: &[&str] = &[
    "Endpoint",
    "EndpointWithoutRequest",
    "EndpointWithMapping",
    "EndpointWithoutRequestMapper",
    "EndpointWithMapper",
    "EndpointWithoutRequestWithMapping",
    "NoRequest",
    "Fluent",
];

pub(crate) struct Fast;

/// What the framework answers when a request is not valid.
fn errors() -> Value {
    let props = vec![
        (
            "statusCode".to_owned(),
            json!({"type": "integer", "format": "int32"}),
        ),
        ("message".to_owned(), text()),
        (
            "errors".to_owned(),
            json!({"type": "object", "additionalProperties": {"type": "array", "items": text()}}),
        ),
    ];
    crate::model::object_schema(props, Vec::new())
}

/// Settings of `UseFastEndpoints(c => ...)` are kept as facts under these names.
fn setting(w: &Web<'_>, name: &str) -> Option<String> {
    let found = w
        .kept
        .iter()
        .rev()
        .find(|k| k.text.as_deref() == Some(name))?;
    found.paths.first().cloned()
}

fn is_endpoint(prog: &Program, class: &Rc<Class>) -> bool {
    parent(prog, class).is_some()
}

/// The library class an endpoint is made from, with its request and response.
fn parent(prog: &Program, class: &Rc<Class>) -> Option<(Option<Type>, Option<Type>)> {
    for ty in prog.ancestors(class) {
        let simple = ty.simple();
        // `Ep.Req<TRequest>.Res<TResponse>` keeps its types in its text.
        if ty.name.starts_with("Ep.") || ty.name.contains(".Ep.") {
            let find = |mark: &str| {
                let rest = ty.name.split_once(mark)?.1;
                let name = rest.split(['>', ',']).next()?;
                Some(Type::plain(name.trim()))
            };
            let last = ty.args.first().cloned();
            let response = find("Res<").or_else(|| last.clone().filter(|_| simple == "Res"));
            let request = find("Req<").or_else(|| last.filter(|_| simple == "Req"));
            return Some((request, response));
        }
        if !PARENTS.contains(&simple) {
            continue;
        }
        return Some(if simple.starts_with("EndpointWithoutRequest") {
            (None, ty.arg(0).cloned())
        } else {
            (ty.arg(0).cloned(), ty.arg(1).cloned())
        });
    }
    None
}

impl Dialect for Fast {
    fn packages(&self) -> &[&str] {
        &["FastEndpoints"]
    }

    fn triggers(&self) -> &[&str] {
        &["UseFastEndpoints", "MapFastEndpoints"]
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        (ty.simple() == "IResponseSender").then_some(Val::Host(SEND, 0))
    }

    fn starts(&self, _w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> bool {
        is_endpoint(vm.prog, class) || vm.prog.ancestor(class, &["Group", "SubGroup"]).is_some()
    }

    fn member(&self, w: &mut Web<'_>, vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        let Val::Obj(o) = recv else { return None };
        let own = vm.prog.find_field(&o.ty, name).is_some();
        if own || !is_endpoint(vm.prog, &o.class) {
            return None;
        }
        match name {
            "Send" => Some(Val::Host(SEND, 0)),
            "Files" if w.now().is_some() => Some(w.uploads()),
            "Form" if w.now().is_some() => Some(Val::Host(PARAMS, 4)),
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
        // `Summary(s => s.Summary = "...")`
        if let (Val::Host(DEF, k), Val::Str(text)) = (on, val) {
            let key = if name == "Summary" {
                "summary:"
            } else {
                "description:"
            };
            if matches!(name.as_str(), "Summary" | "Description") {
                w.told
                    .entry(*k)
                    .or_default()
                    .notes
                    .push(format!("{key}{text}"));
            }
            return true;
        }
        // `Response = new() { ... }` is what gets sent.
        if name == "Response" && w.now().is_some() {
            if let Val::Obj(o) = on {
                if is_endpoint(vm.prog, &o.class) {
                    w.answer_with(vm, val, STYLE);
                    return true;
                }
            }
            return false;
        }
        if !frame.scope.unit.imports_from("FastEndpoints") {
            return false;
        }
        let key = match name.as_str() {
            "RoutePrefix" => "fast.prefix",
            "PrependToRoute" if matches!(val, Val::Bool(true)) => "fast.prepend",
            "Prefix" => "fast.version",
            "DefaultVersion" => "fast.default",
            _ => return false,
        };
        let text = match val {
            Val::Str(s) => s.clone(),
            Val::Int(n) => n.to_string(),
            _ => String::new(),
        };
        if key == "fast.prefix" && !matches!(val, Val::Str(_) | Val::Null) {
            w.open_front(&frame.file(), line, "RoutePrefix");
        }
        w.keep(Kept {
            text: Some(key.to_owned()),
            paths: vec![text],
            ..Kept::default()
        });
        true
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        // The settings are read here, the application goes on with the call.
        if matches!(c.name, "UseFastEndpoints" | "MapFastEndpoints") {
            if let Some(f) = c.args.iter().map(|(_, v)| v).find(|v| v.is_fn()) {
                let config = Val::Typed(Type::plain("Config"));
                vm.invoke(w, f, vec![(None, config)]);
            }
            return None;
        }
        match c.recv {
            Some(Val::Host(DEF, k)) => {
                define(w, vm, frame, c, *k);
                Some(Val::Host(DEF, *k))
            }
            Some(Val::Host(SEND, _)) => send(w, vm, c),
            None => {
                let this = frame.this.iter().rev().find_map(|v| match v {
                    Val::Obj(o) => Some(o),
                    _ => None,
                })?;
                // A method of the program with this name comes first.
                if vm
                    .prog
                    .find_method(&this.ty, c.name, c.args.len())
                    .is_some()
                {
                    return None;
                }
                if let Some(k) = w.scope.last().copied().filter(|_| w.reads.is_empty()) {
                    vm.prog.ancestors(&this.class).iter().find(|t| {
                        PARENTS.contains(&t.simple())
                            || matches!(
                                t.simple(),
                                "Group" | "SubGroup" | "Req" | "Res" | "NoReq" | "NoRes"
                            )
                    })?;
                    define(w, vm, frame, c, k);
                    return Some(Val::Host(DEF, k));
                }
                if !is_endpoint(vm.prog, &this.class) {
                    return None;
                }
                inside(w, vm, c)
            }
            _ => None,
        }
    }
}

/// One line of `Configure()`: of an endpoint, or of a group for those in it.
fn define(w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>, k: usize) {
    let words: Vec<String> = c
        .args
        .iter()
        .flat_map(|(_, v)| v.items())
        .filter_map(|v| v.word())
        .collect();
    let method = verb(c.name).filter(|_| c.name != "Options" && c.arg(0).is_some());
    if let Some(method) = method {
        w.kept[k].methods.push(method.to_owned());
    }
    if method.is_some() || c.name == "Routes" {
        let all = c.args.iter().all(|(_, v)| match v {
            Val::Str(_) => true,
            Val::List(list) => list.iter().all(|v| matches!(v, Val::Str(_))),
            _ => false,
        });
        if all || method.is_none() {
            w.kept[k].paths.extend(words);
        } else {
            match path_arg(w, frame, c, c.arg(0)) {
                Some(path) => w.kept[k].paths.push(path),
                // Reported there, so not once more for the class.
                None => w.kept[k].line = c.line,
            }
        }
        return;
    }
    match c.name {
        "Verbs" => w.kept[k]
            .methods
            .extend(words.iter().map(|m| m.to_uppercase())),
        // A group: `Configure("admin", ep => ep.AllowAnonymous())`.
        "Configure" => {
            w.kept[k].text = c.str(0).map(str::to_owned);
            if let Some(f) = c.last().filter(|v| v.is_fn()).cloned() {
                vm.invoke(w, &f, vec![(None, Val::Host(DEF, k))]);
            }
        }
        "Group" => {
            if let Some(ty) = c.types.first() {
                w.kept[k].vals.push(Val::Type(ty.clone()));
            }
        }
        "AllowAnonymous" => w.kept[k].login = Some(Login::Open),
        "AuthSchemes" => {
            w.kept[k].login = Some(Login::Named {
                names: c.args.iter().filter_map(|(_, v)| scheme_name(v)).collect(),
                optional: false,
            });
        }
        "Roles" | "Policies" | "Permissions" | "PermissionsAll" | "Claims" | "ClaimsAll"
        | "Policy" => {
            if w.kept[k].login.is_none() {
                w.kept[k].login = Some(Login::Need(Vec::new()));
            }
        }
        "AllowFormData" | "AllowFileUploads" => {
            w.kept[k].flag = true;
            if c.args.iter().any(|(_, v)| matches!(v, Val::Bool(true))) {
                w.kept[k].vals.push(Val::Bool(true));
            }
        }
        "RoutePrefixOverride" => {
            let given = c.str(0).unwrap_or("").to_owned();
            w.kept[k]
                .vals
                .push(Val::Map(vec![("prefix".to_owned(), Val::Str(given))]));
        }
        "Version" => {
            if let Some(Val::Int(n)) = c.arg(0) {
                w.kept[k].vals.push(Val::Int(*n));
            }
        }
        "Description" | "Options" | "Summary" => {
            if let Some(f) = c.arg(0).filter(|v| v.is_fn()).cloned() {
                vm.invoke(w, &f, vec![(None, Val::Host(DEF, k))]);
            }
        }
        "Produces"
        | "ProducesProblem"
        | "ProducesProblemFE"
        | "ProducesProblemDetails"
        | "Response" => {
            let status = c.args.iter().find_map(|(_, v)| status_of(v));
            let given = c.given_type();
            let mime = words
                .iter()
                .find_map(|m| mime_named(m).filter(|_| m.contains('/')));
            let reply = match (c.name, status) {
                ("Produces" | "Response", s) => {
                    stated_reply(w, s.unwrap_or(200), given.as_ref(), mime.as_deref())
                }
                (_, s) => with_body(
                    Some(s.unwrap_or(400)),
                    PROBLEM,
                    problem(c.name != "ProducesProblem"),
                ),
            };
            w.told.entry(k).or_default().replies.push(reply);
        }
        "WithName" | "WithTags" | "Tags" => {
            let key = if c.name == "WithName" {
                "name:"
            } else {
                "tag:"
            };
            let told = w.told.entry(k).or_default();
            // Swagger ignores plain `Tags`; those of the route metadata count.
            if c.name != "Tags" {
                told.notes.extend(words.iter().map(|t| format!("{key}{t}")));
            }
        }
        _ => {}
    }
}

/// Calls of the endpoint's own methods inside its handler.
fn inside(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    w.now()?;
    let ty = c.types.first().cloned();
    Some(match c.name {
        "Route" => w.value(Place::Path, c.arg(0), ty.as_ref(), true),
        "Query" => {
            let must = !c.args.iter().any(|(_, v)| matches!(v, Val::Bool(false)));
            w.value(Place::Query, c.arg(0), ty.as_ref(), must)
        }
        "ThrowError" | "ThrowIfAnyErrors" | "SendErrorsAsync" => {
            let status = c
                .args
                .iter()
                .skip(1)
                .find_map(|(_, v)| status_of(v))
                .unwrap_or(400);
            let now = w.now()?;
            now.reply(Some(status), Some(PROBLEM), Some(errors()));
            if c.name == "ThrowError" {
                now.stop();
            }
            Val::Null
        }
        name if name.starts_with("Send") && name.ends_with("Async") => return send(w, vm, c),
        _ => return None,
    })
}

/// `Send.OkAsync(x)` and the older `SendOkAsync(x)`.
fn send(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    w.now()?;
    let name = c.name.strip_prefix("Send").unwrap_or(c.name);
    let name = name.strip_suffix("Async").unwrap_or(name);
    let is_token = |v: &Val| {
        matches!(v, Val::Typed(t) if t.simple() == "CancellationToken") || matches!(v, Val::Bool(_))
    };
    let value = c
        .args
        .iter()
        .find(|(n, _)| matches!(n.as_deref(), Some("responseBody" | "response")))
        .or_else(|| c.args.iter().find(|(n, v)| n.is_none() && !is_token(v)))
        .map(|(_, v)| v);
    let binary = json!({"type": "string", "format": "binary"});
    match name {
        // `SendAsync(response, status)`, `Send.ResponseAsync(response, status)`.
        "" | "Response" => {
            let status = c
                .named("statusCode")
                .or_else(|| c.arg(1))
                .and_then(status_of);
            w.send_value(vm, value?, status.unwrap_or(200), Some(JSON));
        }
        "String" => {
            let status = c.args.iter().skip(1).find_map(|(_, v)| status_of(v));
            w.now()?.send(status.unwrap_or(200), TEXT, text());
        }
        "Result" => {
            let list = answers(&w.schemas, vm, value?, STYLE);
            for reply in list {
                w.now()?.answer(reply);
            }
        }
        "File" | "Stream" | "Bytes" => w.now()?.send(200, BINARY, binary),
        "EventStream" => w.now()?.send(200, "text/event-stream", text()),
        "Headers" => w.now()?.send_nothing(200),
        "Redirect" => {
            let now = w.now()?;
            now.reply(Some(302), None, None);
        }
        "Errors" => {
            let status = c.arg(0).and_then(status_of).unwrap_or(400);
            w.now()?.reply(Some(status), Some(PROBLEM), Some(errors()));
        }
        // `SendCreatedAtAsync<T>(routeValues, response)`.
        "CreatedAt" | "AcceptedAt" => {
            let status = if name == "CreatedAt" { 201 } else { 202 };
            let own = c
                .args
                .iter()
                .filter(|(n, v)| n.is_none() && !is_token(v))
                .nth(1);
            let given = c.named("responseBody").or_else(|| own.map(|(_, v)| v));
            match given {
                Some(v) => w.send_value(vm, v, status, Some(JSON)),
                None => w.now()?.send_nothing(status),
            }
        }
        other => {
            let status = status_named(other)?;
            match value.filter(|_| status == 200) {
                Some(v) => w.send_value(vm, v, status, Some(JSON)),
                None => w.now()?.reply(Some(status), None, None),
            }
        }
    }
    Some(Val::Null)
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>) {
    if !vm.prog.uses(&["FastEndpoints"]) {
        return;
    }
    let node = w.node(NAME, Origin::Made);
    let mut any = false;
    for class in vm.prog.all_classes() {
        if class.is_abstract() || !class.generics.is_empty() {
            continue;
        }
        let Some((request, response)) = parent(vm.prog, &class) else {
            continue;
        };
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        any = true;
        let resolve = |t: Option<Type>| t.map(|t| vm.prog.resolve(&t, &scope, &[]));
        let types = (
            resolve(request).filter(|t| t.simple() != "EmptyRequest"),
            resolve(response).filter(|t| !matches!(t.simple(), "EmptyResponse" | "object")),
        );
        endpoint(w, vm, node, &class, types);
    }
    if any {
        let prefix = setting(w, "fast.prefix");
        w.nodes[node].prefix = prefix.unwrap_or_default();
    }
}

/// Run `Configure` of an endpoint, or the constructor of a group.
fn configure(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> usize {
    let k = w.keep(Kept::default());
    w.scope.push(k);
    let ty = Type::plain(&class.fq);
    if vm.prog.ancestor(class, &["Group", "SubGroup"]).is_some() {
        vm.make(w, class);
    } else if let Some((func, _)) = vm.prog.find_method(&ty, "Configure", 0) {
        let this = Val::Obj(vm.injected(class, ty));
        vm.call_func(w, &func, Some(this), Vec::new());
    }
    w.scope.pop();
    k
}

/// What the groups around an endpoint add: a path, perhaps free access, and
/// replies and tags, which end up in `told`.
fn group(w: &mut Web<'_>, vm: &Vm<'_>, ty: &Type, told: &mut Reading) -> (String, Option<Login>) {
    let Some(class) = vm.prog.class(&ty.name).cloned() else {
        return (String::new(), None);
    };
    let Some(_inside) = Inside::enter(&class) else {
        return (String::new(), None);
    };
    let k = configure(w, vm, &class);
    let own = w.kept[k].clone();
    if let Some(more) = w.told.remove(&k) {
        told.replies.extend(more.replies);
        told.notes
            .extend(more.notes.into_iter().filter(|n| n.starts_with("tag:")));
    }
    let up = vm
        .prog
        .ancestor(&class, &["SubGroup"])
        .and_then(|t| t.arg(0).cloned());
    let (path, login) = match up {
        Some(up) => group(w, vm, &up, told),
        None => (String::new(), None),
    };
    let path = join(&path, own.text.as_deref().unwrap_or(""));
    (path, own.login.or(login))
}

fn endpoint(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    class: &Rc<Class>,
    (request, response): (Option<Type>, Option<Type>),
) {
    let Some(scope) = vm.prog.scope_of(class) else {
        return;
    };
    let k = configure(w, vm, class);
    let mut set = w.kept[k].clone();
    // `[HttpPost("/x")]`, `[AllowAnonymous]` and `[Group<Admin>]`.
    for a in &class.annos {
        let method = a.name.strip_prefix("Http").and_then(verb);
        if let Some(method) = method {
            set.methods.push(method.to_owned());
            set.paths
                .extend(a.values().into_iter().filter_map(|e| vm.text(e, &scope)));
        }
        match a.name.as_str() {
            "AllowAnonymous" => set.login = Some(Login::Open),
            "Group" => set.vals.extend(
                a.types
                    .first()
                    .map(|t| Val::Type(vm.prog.resolve(t, &scope, &[]))),
            ),
            _ => {}
        }
    }
    if set.paths.is_empty() && set.line > 0 {
        return;
    }
    if set.paths.is_empty() || set.methods.is_empty() {
        let reason = "The route of this endpoint is not stated in plain text.";
        w.need(&class.file, class.line, &class.name, reason);
        return;
    }
    let mut told = w.told.remove(&k).unwrap_or_default();
    let mut prefix = String::new();
    let mut override_prefix = None;
    let mut version = setting(w, "fast.default").and_then(|v| v.parse::<i64>().ok());
    for v in &set.vals {
        match v {
            Val::Type(ty) => {
                let (path, login) = group(w, vm, ty, &mut told);
                prefix = path;
                set.login = set.login.take().or(login);
            }
            Val::Map(m) => {
                override_prefix = m.first().and_then(|(_, v)| v.as_str()).map(str::to_owned);
            }
            Val::Int(n) => version = Some(*n),
            _ => {}
        }
    }
    let tag = version.filter(|n| *n > 0).map(|n| {
        let word = setting(w, "fast.version").unwrap_or_else(|| "v".to_owned());
        format!("{word}{n}")
    });
    let encoded = set.vals.iter().any(|v| matches!(v, Val::Bool(true)));
    for method in &set.methods {
        for raw in &set.paths {
            let mut full = join(&prefix, raw);
            if let Some(tag) = &tag {
                full = if setting(w, "fast.prepend").is_some() {
                    join(tag, &full)
                } else {
                    join(&full, tag)
                };
            }
            let types = (request.as_ref(), response.as_ref());
            let form = set.flag.then_some(if encoded { FORM } else { MULTIPART });
            let reading = handler(w, vm, class, types, (method, &full, form));
            // Routes with a prefix of their own leave the common one out.
            let at = match &override_prefix {
                Some(own) => {
                    full = join(own, &full);
                    w.node(NAME, Origin::Made)
                }
                None => node,
            };
            let frame = Frame::new(scope.clone(), Vec::new());
            let mut op = w.op(at, method, &template(&full), &frame, class.line);
            op.handler.clone_from(&class.name);
            op.description.clone_from(&class.doc);
            let mut login = set.login.clone();
            // Every endpoint asks for a login unless it says otherwise.
            login.get_or_insert(Login::Need(Vec::new()));
            for note in &told.notes {
                if let Some(name) = note.strip_prefix("name:") {
                    op.operation_id = Some(name.to_owned());
                } else if let Some(tag) = note.strip_prefix("tag:") {
                    op.tags.push(tag.to_owned());
                } else if let Some(text) = note.strip_prefix("summary:") {
                    op.summary = Some(text.to_owned());
                } else if let Some(text) = note.strip_prefix("description:") {
                    op.description = Some(text.to_owned());
                }
            }
            let mut route = crate::langs::oo::routes::Route {
                op,
                reading,
                login,
                class: class.fq.clone(),
                ..Default::default()
            };
            describe(vm, &mut route.op, &[], &class.annos, &scope);
            overlay(&mut route.reading.replies, told.replies.clone());
            w.route(at, route);
        }
    }
}

/// What the handler takes and answers.
fn handler(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    class: &Rc<Class>,
    (request, response): (Option<&Type>, Option<&Type>),
    (method, path, form): (&str, &str, Option<&str>),
) -> Reading {
    let names = crate::langs::oo::common::path_names(&template(path));
    let mut reading = Reading::new();
    if let Some(ty) = request {
        take(w, vm, &mut reading, ty, (method, &names, form));
        let checked = vm.prog.all_classes().iter().any(|c| {
            let up = vm.prog.ancestor(c, &["Validator", "AbstractValidator"]);
            up.is_some_and(|t| t.arg(0) == Some(ty))
        });
        if checked {
            reading
                .replies
                .push(with_body(Some(400), PROBLEM, errors()));
        }
    }
    add_constrained(w, &mut reading, path);
    let on = Type::plain(&class.fq);
    let mut found = None;
    for (name, count) in [("HandleAsync", 2), ("ExecuteAsync", 2)] {
        let method = vm.prog.find_method(&on, name, count);
        found = found.or(method.filter(|(f, _)| f.body.is_some()));
    }
    let mut returned = false;
    if let Some((func, _)) = found {
        returned = func.name == "ExecuteAsync";
        let args: Args = func
            .params
            .iter()
            .map(|p| {
                let scope = vm.prog.func_scope(&func);
                let ty = p.ty.clone().unwrap_or_default();
                let ty = scope.map_or(ty.clone(), |s| vm.prog.resolve(&ty, &s, &[]));
                (None, vm.instance(w, &ty))
            })
            .collect();
        let this = Val::Obj(vm.injected(class, on));
        let (mut ran, val) = w.handle_method(vm, &func, this, args);
        ran.finish(None);
        reading.absorb(&ran);
        reading.take_request(&ran);
        if returned
            && ran
                .replies
                .iter()
                .all(|r| r.status.is_some_and(|s| s >= 300))
        {
            for reply in answers(&w.schemas, vm, &val, STYLE) {
                reading.answer(reply);
            }
        }
    }
    let good = |r: &crate::model::Reply| r.status.is_none_or(|s| s < 400);
    match response {
        Some(ty) => match typed_results(w, ty) {
            Some(list) => overlay(&mut reading.replies, list),
            None if !reading.replies.iter().any(good) => {
                // Without a call to send, the response object is sent.
                reading.replies.push(stated_reply(w, 200, Some(ty), None));
            }
            None => {
                let schema = w.schemas.of(ty);
                for r in reading.replies.iter_mut().filter(|r| r.unknown && good(r)) {
                    r.unknown = false;
                    r.schema = Some(schema.clone());
                    r.mime = Some(JSON.to_owned());
                }
            }
        },
        None if !returned && !reading.replies.iter().any(good) => reading.replies.push(empty(204)),
        None => {}
    }
    reading
}

/// The request object: its properties come from the path, the query, headers
/// and, for what is left, the body.
fn take(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    ty: &Type,
    (method, names, form): (&str, &[String], Option<&str>),
) {
    let in_body = !matches!(method, "GET" | "HEAD");
    if vm.prog.class(&ty.name).is_none() {
        // A list or a library type is the body itself.
        if in_body {
            add_body(w, reading, ty, &[], true);
        }
        return;
    }
    let mut rest: Vec<(String, Value, bool)> = Vec::new();
    let mut seen = 0;
    for (class, of) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let bound = Program::bind(&class, &of);
        for f in class
            .fields
            .iter()
            .filter(|f| (f.is("public") || f.param) && !f.is("static"))
        {
            let mut g = Given {
                name: f.name.clone(),
                ty: f
                    .ty
                    .as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default(),
                annos: f.annos.clone(),
                has_default: f.optional,
            };
            let must = has_anno(&f.annos, &["Required"]) || f.is("required");
            let named = |a: &Anno| a.value().and_then(Expr::as_str);
            if let Some(name) = anno(&f.annos, "BindFrom").and_then(named) {
                g.name = name;
            }
            seen += 1;
            if has_anno(
                &f.annos,
                &["FromClaim", "HasPermission", "JsonIgnore", "HideFromDocs"],
            ) {
                continue;
            }
            if has_anno(&f.annos, &["FromBody"]) {
                add_body(w, reading, &g.ty, &[], true);
                return;
            }
            if let Some(a) = anno(&f.annos, "FromHeader") {
                let name = named(a).unwrap_or_else(|| g.name.clone());
                let needed = !a
                    .args
                    .iter()
                    .any(|x| matches!(&*x.value.ex, Ex::Bool(false)));
                add_param(
                    w,
                    reading,
                    Place::Header,
                    &name,
                    &g,
                    needed && !g.is_optional(),
                );
                continue;
            }
            if let Some(a) = anno(&f.annos, "FromCookie") {
                let name = named(a).unwrap_or_else(|| g.name.clone());
                add_param(w, reading, Place::Cookie, &name, &g, false);
                continue;
            }
            if let Some(name) = names.iter().find(|n| n.eq_ignore_ascii_case(&g.name)) {
                add_param(w, reading, Place::Path, name, &g, true);
                continue;
            }
            if !in_body || has_anno(&f.annos, &["QueryParam", "FromQuery"]) {
                if is_simple(vm.prog, &g.ty) {
                    let name = w.schemas.json_name(&g.name);
                    add_param(w, reading, Place::Query, &name, &g, must);
                }
                continue;
            }
            rest.push((f.name.clone(), param_schema(w, &g), is_file(&g.ty)));
        }
    }
    if rest.is_empty() || !in_body {
        return;
    }
    let files = rest.iter().any(|(_, _, file)| *file);
    if form.is_some() || files {
        for (name, schema, _) in rest {
            reading.form_field(&w.schemas.json_name(&name), schema, true);
        }
        if let Some(b) = reading.bodies.last_mut() {
            let mime = form.filter(|_| !files).unwrap_or(MULTIPART);
            mime.clone_into(&mut b.mime);
        }
        return;
    }
    // Parts that come from elsewhere are not in the body.
    if rest.len() == seen {
        add_body(w, reading, ty, &[], true);
        return;
    }
    let props = rest
        .into_iter()
        .map(|(n, s, _)| (w.schemas.json_name(&n), s))
        .collect();
    reading.body(JSON, crate::model::object_schema(props, Vec::new()), true);
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn endpoints_groups_and_settings() {
        let api = dotnet(&[
            (
                "Program.cs",
                r#"
using FastEndpoints;
var bld = WebApplication.CreateBuilder(args);
bld.Services.AddAuthenticationJwtBearer(s => s.SigningKey = "k").AddFastEndpoints();
var app = bld.Build();
app.UseFastEndpoints(c => c.Endpoints.RoutePrefix = "api");
app.Run();
"#,
            ),
            (
                "Crates.cs",
                r#"
using FastEndpoints;
namespace Depot;

public class CrateRequest { public int Id { get; set; } public string Label { get; set; } }
public class CrateResponse { public int Id { get; set; } }

public class Admin : Group
{
    public Admin() { Configure("admin", ep => ep.Description(x => x.Produces(401))); }
}

public class SaveCrate : Endpoint<CrateRequest, CrateResponse>
{
    public override void Configure()
    {
        Put("/crates/{id}");
        Group<Admin>();
    }

    public override async Task HandleAsync(CrateRequest req, CancellationToken ct)
    {
        if (req.Id == 0) { await Send.NotFoundAsync(ct); return; }
        await Send.OkAsync(new CrateResponse(), ct);
    }
}

public class ListCrates : EndpointWithoutRequest<List<CrateResponse>>
{
    public override void Configure() { Get("/crates"); AllowAnonymous(); }
    public override async Task HandleAsync(CancellationToken ct)
    {
        var page = Query<int>("page", false);
        await SendAsync(new List<CrateResponse>(), 200, ct);
    }
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            ["GET /api/crates", "PUT /api/admin/crates/{id}"]
        );
        let save = api.op("PUT /api/admin/crates/{id}");
        assert_eq!(params(save), ["path id integer!"]);
        assert_eq!(body(save), "application/json object!");
        assert_eq!(
            statuses(save),
            ["200 application/json CrateResponse", "401", "404"]
        );
        assert_eq!(auth(save), "bearer");
        let list = api.op("GET /api/crates");
        assert_eq!(params(list), ["query page integer"]);
        assert_eq!(statuses(list), ["200 application/json array"]);
        assert_eq!(auth(list), "none");
    }
}
