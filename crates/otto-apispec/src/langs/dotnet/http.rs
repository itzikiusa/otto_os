//! The request and response of ASP.NET Core and its older relatives, and what the
//! .NET frameworks have in common: route templates, how arguments are bound and
//! the attributes that tell of replies and logins.

use std::collections::HashSet;
use std::rc::Rc;

use serde_json::json;

use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::{answers, redirect, Style};
use crate::langs::oo::eval::{CallIn, Frame, Target, Val, Vm};
use crate::langs::oo::handler::{
    empty, mime_named, untold, with_body, Reading, BINARY, FORM, JSON, MULTIPART, TEXT,
};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::room::Inside;
use crate::langs::oo::routes::{text, Dialect, Login, Web};
use crate::langs::oo::schema::{is_file, is_simple, problem, unwrap};
use crate::langs::oo::status::{status_named, status_of};
use crate::langs::oo::text::header_case;
use crate::model::{Op, Place, Reply, Scheme};

pub(crate) const CTX: &str = "aspnet.context";
pub(crate) const REQ: &str = "aspnet.request";
pub(crate) const RES: &str = "aspnet.response";
/// 1 the path, 2 the query, 3 headers, 4 the form, 5 cookies.
pub(crate) const PARAMS: &str = "aspnet.params";
/// The body of an `HttpRequestMessage`, which is read by its own methods.
const CONTENT: &str = "aspnet.content";

pub(crate) const PROBLEM: &str = "application/problem+json";
pub(crate) const TEXT_JSON: &str = "text/json";

pub(crate) const STYLE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: None,
    absent: None,
};

pub(crate) struct Http;

/// The value a name stands for inside a controller, module or page.
fn known_name(name: &str) -> Option<Val> {
    Some(match name {
        "HttpContext" | "Context" => Val::Host(CTX, 0),
        "Request" | "HttpRequest" => Val::Host(REQ, 0),
        "Response" | "HttpResponse" => Val::Host(RES, 0),
        _ => return None,
    })
}

/// The request or response behind a value, also when only its name is known.
pub(crate) fn host_of(val: &Val) -> Option<(&'static str, usize)> {
    match val {
        Val::Host(kind @ (CTX | REQ | RES | PARAMS), id) => Some((*kind, *id)),
        Val::Sym(s) if !s.is_call && s.recv.is_none() => match known_name(&s.name)? {
            Val::Host(kind, id) => Some((kind, id)),
            _ => None,
        },
        _ => None,
    }
}

impl Dialect for Http {
    fn packages(&self) -> &[&str] {
        &[]
    }

    fn triggers(&self) -> &[&str] {
        &[]
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        match ty.simple() {
            "HttpContext" | "DefaultHttpContext" | "HttpContextBase" | "HttpActionContext" => {
                Some(Val::Host(CTX, 0))
            }
            "HttpRequest" | "HttpRequestMessage" | "HttpRequestBase" => Some(Val::Host(REQ, 0)),
            "HttpResponse" | "HttpResponseBase" => Some(Val::Host(RES, 0)),
            // ServiceStack's; another library has a generic type of the same name.
            "IRequest" | "IHttpRequest" if ty.args.is_empty() => Some(Val::Host(REQ, 0)),
            "IResponse" | "IHttpResponse" => Some(Val::Host(RES, 0)),
            _ => None,
        }
    }

    fn member(&self, w: &mut Web<'_>, vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        w.now()?;
        if let Val::Obj(o) = recv {
            // `this.Request` of a controller.
            let own = vm.prog.find_field(&o.ty, name).is_some();
            return known_name(name).filter(|_| !own);
        }
        if matches!(recv, Val::Host(CONTENT, _)) {
            return (name == "Headers").then_some(Val::Host(PARAMS, 3));
        }
        // `filterContext.HttpContext`, `HttpContext.Current`.
        if let Val::Typed(_) | Val::Sym(_) = recv {
            if name == "HttpContext" || (name == "Current" && host_of(recv).is_some()) {
                return Some(Val::Host(CTX, 0));
            }
        }
        let (kind, id) = host_of(recv)?;
        match kind {
            CTX => known_name(name),
            REQ => Some(match name {
                "Query" | "QueryString" | "Params" => Val::Host(PARAMS, 2),
                "Headers" => Val::Host(PARAMS, 3),
                "Form" => Val::Host(PARAMS, 4),
                "Cookies" => Val::Host(PARAMS, 5),
                "RouteValues" => Val::Host(PARAMS, 1),
                "Files" => w.uploads(),
                "Content" => Val::Host(CONTENT, 0),
                "Method" | "Scheme" | "Protocol" | "HttpMethod" => {
                    Val::Typed(Type::plain("String"))
                }
                "Body" | "BodyReader" | "InputStream" => w.raw_body(),
                "HttpContext" => Val::Host(CTX, 0),
                "ContentType" | "UserAgent" => w.value(
                    Place::Header,
                    Some(&Val::str(&header_case(name))),
                    None,
                    false,
                ),
                _ => return None,
            }),
            PARAMS => match (id, name) {
                (_, "Count" | "Keys" | "Values" | "Length") => None,
                (4, "Files") => Some(w.uploads()),
                (3, _) => Some(parameter(w, id, Some(&Val::str(&header_case(name))))),
                // Nancy's dynamic dictionaries.
                _ => Some(parameter(w, id, Some(&Val::str(name)))),
            },
            _ => matches!(
                name,
                "Body" | "OutputStream" | "Output" | "BodyWriter" | "Headers"
            )
            .then(|| recv.clone()),
        }
    }

    fn index(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, at: &[Val]) -> Option<Val> {
        w.now()?;
        match host_of(recv)? {
            (PARAMS, id) => Some(parameter(w, id, at.first())),
            // `Request["x"]` looks everywhere.
            (REQ, _) => Some(parameter(w, 2, at.first())),
            _ => None,
        }
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        _frame: &Frame,
        to: &Target,
        val: &Val,
        _line: u32,
    ) -> bool {
        match to {
            Target::Member(on, name) => match (host_of(on), name.as_str()) {
                (Some((RES, _)), "StatusCode") => {
                    if let Some(now) = w.now() {
                        now.status_from(Some(val));
                    }
                    true
                }
                (Some((RES, _)), "ContentType") => {
                    let mime = val.word().and_then(|m| mime_named(&m));
                    if let (Some(now), Some(mime)) = (w.now(), mime) {
                        now.mime(&mime);
                    }
                    true
                }
                (Some((RES, _)), _) => true,
                // A filter that answers itself: `context.Result = new UnauthorizedResult()`.
                (Some((CTX, _)), "Response") | (_, "Result") if w.now().is_some() => {
                    let list = answers(&w.schemas, vm, val, STYLE);
                    if let Some(now) = w.now() {
                        for reply in list {
                            now.answer(reply);
                        }
                    }
                    true
                }
                _ => false,
            },
            Target::Index(on, at) => {
                if !matches!(host_of(on), Some((RES, _))) {
                    return false;
                }
                let key = at.first().and_then(Val::word).unwrap_or_default();
                let mime = val.word().and_then(|m| mime_named(&m));
                if key.eq_ignore_ascii_case("content-type") {
                    if let (Some(now), Some(mime)) = (w.now(), mime) {
                        now.mime(&mime);
                    }
                }
                true
            }
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        w.now()?;
        let recv = c.recv?;
        // `Response` alone is a module of a library there.
        if frame.scope.unit.is_fsharp() && matches!(recv, Val::Sym(_)) {
            return None;
        }
        if matches!(recv, Val::Host(CONTENT, _)) {
            return content(w, c);
        }
        let (kind, id) = host_of(recv)?;
        match kind {
            CTX => match c.name {
                "GetRouteValue" => Some(parameter(w, 1, c.arg(0))),
                _ => None,
            },
            PARAMS => match c.name {
                "TryGetValue"
                | "Get"
                | "GetValues"
                | "GetValue"
                | "GetCommaSeparatedValues"
                | "GetFile"
                | "GetValueOrDefault" => Some(parameter(w, id, c.arg(0))),
                "ContainsKey" | "Contains" => {
                    parameter(w, id, c.arg(0));
                    Some(Val::Unknown)
                }
                _ => None,
            },
            REQ => request(w, c),
            _ => response(w, vm, c),
        }
    }
}

fn parameter(w: &mut Web<'_>, id: usize, name: Option<&Val>) -> Val {
    let place = match id {
        1 => Place::Path,
        2 => Place::Query,
        3 => Place::Header,
        5 => Place::Cookie,
        _ => {
            if let (Some(Val::Str(name)), Some(now)) = (name, w.now()) {
                now.form_field(name, text(), false);
            }
            return Val::Typed(Type {
                nullable: true,
                ..Type::plain("String")
            });
        }
    };
    w.value(place, name, None, false)
}

/// Turn the form of a request into one that carries files.
pub(crate) fn multipart(reading: &mut Reading) {
    if let Some(b) = reading.bodies.iter_mut().find(|b| b.mime == FORM) {
        b.mime = MULTIPART.to_owned();
    }
}

/// `Request.Content.ReadAsMultipartAsync()` and its relatives.
fn content(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    Some(match c.name {
        "ReadAsMultipartAsync" => w.uploads(),
        "ReadAsFormDataAsync" => {
            w.now()?
                .body(FORM, json!({"type": "object", "properties": {}}), true);
            Val::Host(PARAMS, 4)
        }
        "ReadAsAsync" | "ReadFromJsonAsync" => match c.given_type() {
            Some(ty) => w.typed_body(JSON, &ty, true),
            None => w.raw_body(),
        },
        name if name.starts_with("ReadAs") || name.starts_with("CopyTo") => w.raw_body(),
        _ => return None,
    })
}

fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    Some(match c.name {
        "ReadFromJsonAsync" | "ReadAsAsync" | "DeserializeJsonAsync" => match c.given_type() {
            Some(ty) => w.typed_body(JSON, &ty, true),
            None => w.raw_body(),
        },
        "ReadFormAsync" => {
            w.now()?
                .body(FORM, json!({"type": "object", "properties": {}}), true);
            Val::Host(PARAMS, 4)
        }
        "GetHeader" => parameter(w, 3, c.arg(0)),
        "EnableBuffering" | "GetDisplayUrl" | "GetEncodedUrl" => Val::Unknown,
        // Web API 2 makes its responses from the request.
        "CreateResponse" | "CreateErrorResponse" => return None,
        "GetQueryNameValuePairs" => Val::Host(PARAMS, 2),
        _ => return None,
    })
}

fn response(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    match c.name {
        "WriteAsync" | "Write" => w.send_value(vm, c.arg(0)?, 200, None),
        "WriteAsJsonAsync" => w.send_value(vm, c.arg(0)?, 200, Some(JSON)),
        "Redirect" => {
            let flag = |i: usize| matches!(c.arg(i), Some(Val::Bool(true)));
            let status = redirect(flag(1), flag(2));
            let now = w.now()?;
            now.status(Some(status));
            now.send_nothing(status);
        }
        "SendFileAsync" | "TransmitFile" | "BinaryWrite" | "WriteFile" => {
            w.now()?
                .send(200, BINARY, json!({"type": "string", "format": "binary"}));
        }
        "CompleteAsync" | "End" | "EndRequest" => w.now()?.send_nothing(200),
        "Append" | "Add" | "AppendHeader" | "AddHeader" => {
            let key = c.arg(0).and_then(Val::word).unwrap_or_default();
            let mime = c.arg(1).and_then(Val::word).and_then(|m| mime_named(&m));
            if key.eq_ignore_ascii_case("content-type") {
                w.now()?.mime(&mime?);
            }
        }
        // Nancy and ServiceStack build their answers from it.
        "AsJson" | "AsXml" | "AsText" | "AsRedirect" | "AsFile" | "FromStream" => return None,
        _ => {}
    }
    Some(Val::Null)
}

// ---- templates ----

/// A route template with every constraint taken out: `{id:int}` becomes
/// `{id}`, a segment that is optional or has a default becomes `{id?}`, and
/// `{*rest}` takes the name alone.
pub(crate) fn template(raw: &str) -> String {
    let raw = raw.trim_start_matches('~');
    let mut out = String::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '{' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // A doubled brace is the character itself, which no real path has.
        if chars.get(i + 1) == Some(&'{') {
            i += 2;
            continue;
        }
        let start = i + 1;
        let mut depth = 1;
        i += 1;
        while i < chars.len() && depth > 0 {
            match chars[i] {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
        let end = if depth == 0 { i - 1 } else { i };
        let inner: String = chars[start..end].iter().collect();
        let stars = inner.starts_with('*');
        let inner = inner.trim_start_matches('*');
        let at = inner.find([':', '=', '?']).unwrap_or(inner.len());
        let name = inner[..at].trim();
        let tail = &inner[at..];
        // A default is after the constraints, outside of their brackets.
        let mut depth = 0;
        let has_default = tail.chars().any(|c| {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            c == '=' && depth == 0
        });
        let optional = !stars && (tail.ends_with('?') || has_default);
        out.push('{');
        out.push_str(name);
        if optional {
            out.push('?');
        }
        out.push('}');
    }
    out
}

/// The type a constraint such as `{id:int}` gives a parameter.
pub(crate) fn constraint_types(raw: &str) -> Vec<(String, &'static str)> {
    let mut out = Vec::new();
    for part in raw.split('{').skip(1) {
        let Some((name, rest)) = part.split_once(':') else {
            continue;
        };
        if name.contains('}') {
            continue;
        }
        let word: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let ty = match word.as_str() {
            "int" | "min" | "max" | "range" => "int",
            "long" => "long",
            "guid" => "Guid",
            "bool" => "bool",
            "decimal" => "decimal",
            "double" => "double",
            "float" => "float",
            "datetime" => "DateTime",
            _ => continue,
        };
        out.push((name.trim_start_matches('*').to_owned(), ty));
    }
    out
}

/// Names in a template that no argument stands for still have the type of their
/// constraint.
pub(crate) fn add_constrained(w: &Web<'_>, reading: &mut Reading, raw: &str) {
    for (name, ty) in constraint_types(raw) {
        let known = reading
            .params
            .iter()
            .any(|p| p.place == Place::Path && p.name == name && p.schema != text());
        if !known {
            reading
                .params
                .retain(|p| !(p.place == Place::Path && p.name == name));
            reading.param(Place::Path, &name, w.schemas.of(&Type::plain(ty)), true);
        }
    }
}

// ---- arguments ----

/// How a framework decides where an argument without an attribute comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binding {
    Minimal,
    /// A controller with `[ApiController]`.
    Api,
    /// Any other controller, and Razor pages.
    Mvc,
    /// Web API 2.
    Old,
}

pub(crate) struct At<'a> {
    pub names: &'a [String],
    pub method: &'a str,
    pub binding: Binding,
    pub consumes: &'a [String],
    pub services: &'a HashSet<String>,
}

impl At<'_> {
    /// Whether the body may be bound without being asked for.
    fn has_body(&self) -> bool {
        !matches!(self.method, "GET" | "HEAD" | "DELETE" | "OPTIONS" | "TRACE")
    }

    /// Whether it is only for methods that send a form.
    fn posts(&self) -> bool {
        self.has_body() && self.method != "ANY"
    }

    /// The name as the template writes it; the frameworks ignore case.
    fn named(&self, name: &str) -> Option<&String> {
        self.names.iter().find(|n| n.eq_ignore_ascii_case(name))
    }
}

/// Arguments the framework fills in from something that is not in the request.
fn is_special(name: &str) -> bool {
    matches!(
        name,
        "HttpContext"
            | "HttpRequest"
            | "HttpResponse"
            | "CancellationToken"
            | "ClaimsPrincipal"
            | "IPrincipal"
            | "HttpRequestMessage"
            | "IFormatProvider"
            | "LinkGenerator"
            | "ISender"
            | "WebSocket"
            | "ModelStateDictionary"
            | "IUrlHelper"
    ) || name.starts_with("ILogger")
}

/// Names of the types that are registered as services.
pub(crate) fn services(prog: &Program) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut look = |e: &Expr| {
        let Some(c) = e.as_call() else { return };
        let adds = [
            "AddSingleton",
            "AddScoped",
            "AddTransient",
            "AddDbContext",
            "AddHttpClient",
            "TryAddSingleton",
            "TryAddScoped",
            "TryAddTransient",
            "AddDbContextPool",
            "Register",
            "AddKeyedSingleton",
            "AddKeyedScoped",
            "AddKeyedTransient",
            "AddDbContextFactory",
        ];
        if !adds.contains(&c.name.as_str()) {
            return;
        }
        out.extend(c.types.iter().map(|t| t.simple().to_owned()));
        for arg in &c.args {
            match &*arg.value.ex {
                Ex::TypeOf(t) => {
                    out.insert(t.simple().to_owned());
                }
                Ex::New(n) => {
                    out.insert(n.ty.simple().to_owned());
                }
                _ => {}
            }
        }
    };
    for unit in &prog.units {
        visit(&unit.stmts, &mut look);
        for class in &unit.classes {
            visit_class(class, &mut look);
        }
    }
    out
}

/// Bind one argument of a handler.
pub(crate) fn bind(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, g: &Given, at: &At<'_>) {
    let mut ty = unwrap(&g.ty);
    ty.nullable |= g.ty.nullable;
    let must = has_anno(&g.annos, &["Required", "BindRequired"]);
    let needed = match at.binding {
        Binding::Minimal => !g.is_optional(),
        // Web API picks an action by its arguments: without a value for one that
        // has no default, it is not found, nullable or not.
        Binding::Old => must || !g.has_default,
        _ => must,
    };
    for a in &g.annos {
        let stated = a.get("Name").and_then(Expr::as_str);
        let name = stated.unwrap_or_else(|| g.name.clone());
        match a.name.as_str() {
            "FromServices" | "FromKeyedServices" | "BindNever" | "Service" | "Inject" => return,
            "FromRoute" => {
                let name = at.named(&name).cloned().unwrap_or(name);
                add_param(w, reading, Place::Path, &name, g, true);
                return;
            }
            "FromUri" if at.named(&g.name).is_some() => {
                add_param(w, reading, Place::Path, &g.name, g, true);
                return;
            }
            "FromQuery" | "FromUri" => {
                if is_simple(vm.prog, &ty) {
                    add_param(w, reading, Place::Query, &name, g, needed);
                } else {
                    spread(w, vm, reading, &ty, at, Some(Place::Query));
                }
                return;
            }
            "FromHeader" => {
                let needed = needed && (must || at.binding != Binding::Old);
                add_param(w, reading, Place::Header, &name, g, needed);
                return;
            }
            "FromBody" => {
                let optional = g.is_optional() || a.get("EmptyBodyBehavior").is_some();
                json_body(w, reading, &ty, at, !optional);
                return;
            }
            "FromForm" => {
                form(w, vm, reading, g, (&ty, &name), at);
                return;
            }
            "AsParameters" => {
                spread(w, vm, reading, &ty, at, None);
                return;
            }
            _ => {}
        }
    }
    if is_special(ty.simple()) {
        return;
    }
    if is_file(&ty) && !matches!(ty.simple(), "Stream" | "PipeReader") {
        form(w, vm, reading, g, (&ty, &g.name), at);
        return;
    }
    if ty.simple() == "IFormCollection" || ty.simple() == "FormCollection" {
        reading.body(FORM, json!({"type": "object"}), true);
        return;
    }
    if let Some(name) = at.named(&g.name).cloned() {
        add_param(w, reading, Place::Path, &name, g, true);
        // These take it from the query when the path does not have it.
        if matches!(at.binding, Binding::Mvc | Binding::Old) {
            reading.loose.insert(name);
        }
        return;
    }
    if is_simple(vm.prog, &ty) {
        let list =
            at.binding != Binding::Minimal && matches!(ty.simple(), "[]" | "List" | "IEnumerable");
        if at.binding == Binding::Mvc && at.posts() {
            // The form is asked first, then the path and the query.
            form(w, vm, reading, g, (&ty, &g.name), at);
            return;
        }
        if !(list && at.has_body() && at.binding != Binding::Mvc) {
            add_param(w, reading, Place::Query, &g.name, g, needed);
            return;
        }
    }
    let class = vm.prog.class(&ty.name);
    // A type that makes itself from the request.
    if class.is_some_and(|c| c.method("BindAsync").is_some()) {
        let note = format!("{} is made from the request by its own code.", ty.simple());
        reading.notes.push(note);
        return;
    }
    let service = class.is_some_and(|c| c.is_abstract())
        || at.services.contains(ty.simple())
        || (class.is_none() && !is_body(&ty));
    match at.binding {
        Binding::Minimal | Binding::Api if service => {}
        Binding::Minimal if !at.has_body() => {}
        Binding::Mvc => {
            let place = (!at.has_body()).then_some(Place::Query);
            if place.is_some() || at.method == "ANY" {
                spread(w, vm, reading, &ty, at, Some(Place::Query));
            } else {
                object_params(w, vm, reading, &ty, None);
            }
        }
        Binding::Old if ty.name.is_empty() => reading.body_unknown = true,
        _ => json_body(w, reading, &ty, at, !g.is_optional()),
    }
}

/// The body of an action. Controllers of ASP.NET Core read JSON under more names
/// than one unless they are told what they take.
fn json_body(w: &Web<'_>, reading: &mut Reading, ty: &Type, at: &At<'_>, required: bool) {
    add_body(w, reading, ty, at.consumes, required);
    let core = matches!(at.binding, Binding::Api | Binding::Mvc);
    if core && at.consumes.is_empty() && !is_file(ty) {
        for mime in [TEXT_JSON, "application/*+json"] {
            add_body(w, reading, ty, &[mime.to_owned()], required);
        }
    }
}

/// Whether a library type holds the body rather than being a service.
fn is_body(ty: &Type) -> bool {
    use crate::langs::oo::schema::{is_list, is_map};
    let name = ty.simple();
    is_list(name)
        || is_map(name)
        || matches!(
            name,
            "JsonDocument"
                | "JsonElement"
                | "JsonNode"
                | "JsonObject"
                | "JsonArray"
                | "JObject"
                | "JToken"
                | "JArray"
                | "Stream"
                | "PipeReader"
                | "object"
                | "dynamic"
                | "Object"
                | "JsonPatchDocument"
                | "ExpandoObject"
                | "Delta"
                | ""
        )
}

/// Every property of an object is a parameter of its own.
fn spread(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    ty: &Type,
    at: &At<'_>,
    place: Option<Place>,
) {
    for (class, of) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let Some(_inside) = Inside::enter(&class) else {
            continue;
        };
        let bound = Program::bind(&class, &of);
        for f in class.fields.iter().filter(|f| f.is("public") || f.param) {
            if f.is("static") || f.is("const") || (f.is("getter") && !f.param) {
                continue;
            }
            let g = Given {
                name: f.name.clone(),
                ty: f
                    .ty
                    .as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &bound))
                    .unwrap_or_default(),
                annos: f.annos.clone(),
                has_default: f.optional,
            };
            match place {
                Some(place) => {
                    let own = f
                        .annos
                        .iter()
                        .find(|a| a.name == "FromQuery" || a.name == "BindProperty");
                    let name = own.and_then(|a| a.get("Name")).and_then(Expr::as_str);
                    let name = name.unwrap_or_else(|| f.name.clone());
                    let elsewhere = f.annos.iter().any(|a| {
                        a.name.starts_with("From") && a.name != "FromQuery" && a.name != "FromUri"
                    });
                    if elsewhere || at.named(&name).is_some() {
                        bind(w, vm, reading, &g, at);
                    } else if is_simple(vm.prog, &g.ty) {
                        let must = has_anno(&f.annos, &["Required", "BindRequired"]);
                        add_param(w, reading, place, &name, &g, must);
                    }
                }
                None => bind(w, vm, reading, &g, at),
            }
        }
    }
}

fn form(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    g: &Given,
    (ty, name): (&Type, &str),
    at: &At<'_>,
) {
    let file = is_file(ty);
    if file || is_simple(vm.prog, ty) {
        // Outside of minimal APIs a missing value is no error by itself.
        let must = match at.binding {
            Binding::Minimal => !g.is_optional(),
            _ => has_anno(&g.annos, &["Required", "BindRequired"]),
        };
        reading.form_field(name, param_schema(w, g), must);
        // Such a controller turns away a request that is no form.
        if matches!(at.binding, Binding::Api) {
            reading.need_body();
        }
    } else {
        object_params(w, vm, reading, ty, None);
    }
    let holds_file = vm
        .prog
        .lineage(ty)
        .iter()
        .any(|(c, _)| c.fields.iter().any(|f| f.ty.as_ref().is_some_and(is_file)));
    if file || holds_file || at.consumes.iter().any(|m| m == MULTIPART) {
        multipart(reading);
    }
}

// ---- attributes ----

/// Attributes of a controller or method, those of its parents included.
pub(crate) fn inherited(prog: &Program, class: &Rc<Class>) -> Vec<Anno> {
    prog.lineage(&Type::plain(&class.fq))
        .iter()
        .flat_map(|(c, _)| c.annos.iter().cloned())
        .collect()
}

/// What `[Authorize]` and `[AllowAnonymous]` say. Letting everybody in wins,
/// wherever it is written.
pub(crate) fn login(vm: &Vm<'_>, own: &[Anno], class: &[Anno], scope: &Scope) -> Option<Login> {
    if has_anno(own, &["AllowAnonymous"]) || has_anno(class, &["AllowAnonymous"]) {
        return Some(Login::Open);
    }
    let found = own.iter().chain(class).find(|a| {
        a.name == "Authorize" || a.name.ends_with("Authorize") || a.name == "Authenticate"
    })?;
    let names = found
        .get("AuthenticationSchemes")
        .and_then(|e| scheme_name(&vm.constant(e, scope)))
        .map(|s| {
            s.split(',')
                .map(|n| n.trim().to_owned())
                .collect::<Vec<_>>()
        });
    Some(match names {
        Some(names) => Login::Named {
            names,
            optional: false,
        },
        None => Login::Need(Vec::new()),
    })
}

/// The name of a login scheme, as text or as a library's constant.
pub(crate) fn scheme_name(val: &Val) -> Option<String> {
    let owner = match val {
        Val::Str(s) => return Some(s.clone()),
        Val::Sym(s) if s.name == "AuthenticationScheme" => s.recv.as_ref()?.word()?,
        _ => return None,
    };
    let name = match owner.as_str() {
        "JwtBearerDefaults" => "Bearer",
        "CookieAuthenticationDefaults" => "Cookies",
        "NegotiateDefaults" => "Negotiate",
        _ => return None,
    };
    Some(name.to_owned())
}

/// Name, group, summary and the other facts attributes state of an operation.
pub(crate) fn describe(vm: &Vm<'_>, op: &mut Op, own: &[Anno], class: &[Anno], scope: &Scope) {
    let text = |e: Option<&Expr>| e.and_then(|e| vm.text(e, scope));
    // An XML comment is the summary.
    if op.summary.is_none() {
        op.summary = op.description.take();
    }
    for a in own {
        match a.name.as_str() {
            "SwaggerOperation" | "OpenApiOperation" | "OpenApiOperationAttribute" => {
                op.summary = text(a.get("Summary").or_else(|| a.value())).or(op.summary.take());
                op.description = text(a.get("Description")).or(op.description.take());
                op.operation_id = text(a.get("OperationId")).or(op.operation_id.take());
                for tag in words(vm, a.get("Tags"), scope) {
                    op.tags.push(tag);
                }
            }
            "EndpointSummary" => op.summary = text(a.value()).or(op.summary.take()),
            "EndpointDescription" => op.description = text(a.value()).or(op.description.take()),
            "EndpointName" => op.operation_id = text(a.value()).or(op.operation_id.take()),
            "Obsolete" => op.deprecated = true,
            name if name.starts_with("Http") || name == "Route" => {
                op.operation_id = op.operation_id.take().or_else(|| text(a.get("Name")));
            }
            _ => {}
        }
    }
    if let Some(a) = anno(own, "Tags").or_else(|| anno(class, "Tags")) {
        for e in a.values() {
            op.tags.extend(text(Some(e)));
        }
    }
    let hidden = |list: &[Anno]| {
        list.iter().any(|a| {
            a.name == "ExcludeFromDescription"
                || a.get("IgnoreApi")
                    .is_some_and(|e| matches!(&*e.ex, Ex::Bool(true)))
        })
    };
    if hidden(own) || hidden(class) {
        op.notes
            .push("The code hides this operation from its documentation.".to_owned());
    }
}

/// Replies stated by `[ProducesResponseType]` and its relatives.
pub(crate) fn declared(
    w: &Web<'_>,
    vm: &Vm<'_>,
    own: &[Anno],
    class: &[Anno],
    scope: &Scope,
) -> Vec<Reply> {
    let mut out: Vec<Reply> = Vec::new();
    for a in own.iter().chain(class) {
        if !matches!(
            a.name.as_str(),
            "ProducesResponseType" | "SwaggerResponse" | "ResponseType" | "Produces"
        ) {
            continue;
        }
        let vals: Vec<Val> = a
            .args
            .iter()
            .map(|x| vm.constant(&x.value, scope))
            .collect();
        let ty = a
            .types
            .first()
            .map(|t| vm.prog.resolve(t, scope, &[]))
            .or_else(|| {
                vals.iter().find_map(|v| match v {
                    Val::Type(t) => Some(t.clone()),
                    _ => None,
                })
            });
        if a.name == "Produces" && ty.is_none() {
            continue;
        }
        let status = vals.iter().find_map(status_of).unwrap_or(200);
        let mime = vals.iter().find_map(|v| match v {
            Val::Str(s) if s.contains('/') => Some(s.clone()),
            _ => None,
        });
        out.push(stated_reply(w, status, ty.as_ref(), mime.as_deref()));
    }
    out
}

/// A reply of which the status and perhaps the type are stated.
pub(crate) fn stated_reply(
    w: &Web<'_>,
    status: i64,
    ty: Option<&Type>,
    mime: Option<&str>,
) -> Reply {
    match ty {
        Some(ty) if !matches!(ty.simple(), "void" | "Void") => {
            let default = if ty.simple().contains("ProblemDetails") {
                PROBLEM
            } else {
                JSON
            };
            with_body(Some(status), mime.unwrap_or(default), w.schemas.of(ty))
        }
        _ => empty(status),
    }
}

/// Put stated replies over the ones the code gives.
pub(crate) fn overlay(replies: &mut Vec<Reply>, stated: Vec<Reply>) {
    for reply in stated {
        match replies.iter_mut().find(|r| r.status == reply.status) {
            Some(known) if reply.schema.is_some() => *known = reply,
            // A status alone says nothing of the body the code sends.
            Some(known) if known.unknown => {
                known.unknown = false;
                known.schema = None;
                known.mime = None;
            }
            Some(_) => {}
            None => replies.push(reply),
        }
    }
}

/// The replies a `Results<Ok<Order>, NotFound>` lists, or a single one of them.
pub(crate) fn typed_results(w: &Web<'_>, ty: &Type) -> Option<Vec<Reply>> {
    let ty = unwrap(ty);
    if ty.simple() == "Results" && !ty.args.is_empty() {
        return Some(
            ty.args
                .iter()
                .filter_map(|t| typed_results(w, t))
                .flatten()
                .collect(),
        );
    }
    let one = |status: i64| stated_reply(w, status, ty.arg(0), None);
    Some(vec![match ty.simple() {
        "ProblemHttpResult" => Reply {
            status: None,
            mime: Some(PROBLEM.to_owned()),
            schema: Some(problem(false)),
            unknown: false,
        },
        "ValidationProblem" => with_body(Some(400), PROBLEM, problem(true)),
        "ContentHttpResult" => with_body(Some(200), TEXT, text()),
        "JsonHttpResult" => Reply {
            status: None,
            mime: Some(JSON.to_owned()),
            schema: ty.arg(0).map(|t| w.schemas.of(t)),
            unknown: ty.args.is_empty(),
        },
        "FileContentHttpResult"
        | "FileStreamHttpResult"
        | "PhysicalFileHttpResult"
        | "VirtualFileHttpResult" => with_body(
            Some(200),
            BINARY,
            json!({"type": "string", "format": "binary"}),
        ),
        "RedirectHttpResult" | "RedirectToRouteHttpResult" => empty(302),
        "UnauthorizedHttpResult" => empty(401),
        "ForbidHttpResult" => empty(403),
        "EmptyHttpResult" => empty(200),
        "StatusCodeHttpResult" => untold(None),
        name @ ("Ok"
        | "Created"
        | "CreatedAtRoute"
        | "Accepted"
        | "AcceptedAtRoute"
        | "NoContent"
        | "NotFound"
        | "BadRequest"
        | "Conflict"
        | "UnprocessableEntity"
        | "InternalServerError") => one(status_named(name)?),
        _ => return None,
    }])
}

/// The arguments of a lambda or method that is a handler.
pub(crate) fn arguments(vm: &Vm<'_>, handler: &Val) -> Vec<Given> {
    let Val::Fn(f) = handler else {
        return Vec::new();
    };
    f.params()
        .iter()
        .map(|p| Given {
            name: p.name.clone(),
            ty: p
                .ty
                .as_ref()
                .map(|t| vm.resolve(t, &f.frame))
                .unwrap_or_default(),
            annos: p.annos.clone(),
            has_default: p.default.is_some(),
        })
        .collect()
}

/// A scheme by the name of the call that adds it.
pub(crate) fn added_scheme(name: &str) -> Option<(&'static str, Scheme)> {
    Some(match name {
        "AddJwtBearer"
        | "AddMicrosoftIdentityWebApi"
        | "AddOpenIddict"
        | "AddBearerToken"
        | "AddIdentityServerAuthentication"
        | "AddOAuth2Introspection"
        | "AddMicrosoftIdentityWebApiAuthentication"
        | "AddAuthenticationJwtBearer"
        | "AddJWTBearerAuth" => ("Bearer", Scheme::Bearer),
        "AddCookie" | "AddCookieAuth" | "AddAuthenticationCookie" | "AddIdentityCookies" => {
            ("Cookies", Scheme::Cookie(".AspNetCore.Cookies".to_owned()))
        }
        "AddIdentity" | "AddDefaultIdentity" => (
            "Identity.Application",
            Scheme::Cookie(".AspNetCore.Identity.Application".to_owned()),
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_lose_their_constraints() {
        for (raw, want) in [
            ("/a/{id:int}", "/a/{id}"),
            ("a/{id:int?}", "a/{id?}"),
            ("{page=1}", "{page?}"),
            (
                "{controller=Home}/{action=Index}",
                "{controller?}/{action?}",
            ),
            ("/f/{**path}", "/f/{path}"),
            ("/x/{n:regex(^[a-z]{{2}}$)}", "/x/{n}"),
            ("~/top", "/top"),
        ] {
            assert_eq!(template(raw), want, "{raw}");
        }
        assert_eq!(
            constraint_types("/a/{id:int}/{b}"),
            [("id".to_owned(), "int")]
        );
    }
}
