//! The replies a returned value stands for.
//!
//! Response builders of the libraries stay symbolic in the evaluator, so
//! `ResponseEntity.status(CREATED).body(order)` arrives here as the chain of its
//! calls.

use std::rc::Rc;

use serde_json::{json, Value};

use super::eval::{Sym, Val, Vm, MAYBE, VALUE};
use super::handler::{
    add_reply, empty, mime_named, unknown, untold, with_body, BINARY, HTML, JSON, TEXT,
};
use super::ir::Type;
use super::routes::Web;
use super::schema::{is_list, is_wrapper, problem, unwrap, Schemas};
use super::status::{status_named, status_of};
use crate::model::{is_unknown_schema, Reply};

/// How a framework writes plain values.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Style {
    /// Status of a value returned as it is.
    pub status: i64,
    /// Media type of a returned string.
    pub text: &'static str,
    /// Status when nothing is returned.
    pub nothing: Option<i64>,
    /// Status of an empty `Optional`.
    pub absent: Option<i64>,
}

/// Classes whose static methods or constructors make a response.
const OWNERS: &[&str] = &[
    "ResponseEntity",
    "ServerResponse",
    "Response",
    "RestResponse",
    "HttpResponse",
    "MutableHttpResponse",
    "Results",
    "TypedResults",
    "Result",
    "Responses",
    "ResponseBuilder",
    "HttpError",
    "Status",
    "HttpServerResponse",
    "HttpResponseFactory",
    "ActionResults",
    "StatusCode",
    "HttpStatusCode",
];

/// The name and calls of a chain, first call first.
fn links(val: &Val) -> Vec<Rc<Sym>> {
    let mut out = Vec::new();
    let mut at = val.clone();
    while let Val::Sym(s) = at {
        let next = s.recv.clone();
        out.push(s);
        match next {
            Some(v) => at = v,
            None => break,
        }
    }
    out.reverse();
    out
}

/// Replies for a value a handler returned.
pub(crate) fn answers(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val, style: Style) -> Vec<Reply> {
    let mut out = Vec::new();
    let several = val.each();
    for v in &several {
        for reply in one(schemas, vm, v, style) {
            // Null beside a real value adds nothing.
            if several.len() > 1 && matches!(v, Val::Null | Val::Unknown) {
                continue;
            }
            add_reply(&mut out, reply);
        }
    }
    out
}

/// The list built by `new JsonArray().add(a).add(b)`.
fn json_array(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val) -> Option<Value> {
    let chain = links(val);
    let (first, rest) = chain.split_first()?;
    let made = matches!(
        first.name.as_str(),
        "JsonArray" | "JSONArray" | "createArrayNode" | "createArrayBuilder"
    );
    if !first.is_call || !made || !first.args.is_empty() {
        return None;
    }
    let mut items = Vec::new();
    for link in rest {
        match (link.name.as_str(), link.args.as_slice()) {
            ("add" | "put", [(_, item)]) => items.push(body_schema(schemas, vm, item).0),
            ("build" | "copy" | "deepCopy", []) => {}
            _ => return None,
        }
    }
    let items = crate::model::any_of(items);
    Some(json!({"type": "array", "items": items}))
}

/// The object built by `new JsonObject().put("id", 1).put("name", name)`.
fn json_object(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val) -> Option<Value> {
    if let Some(list) = json_array(schemas, vm, val) {
        return Some(list);
    }
    let chain = links(val);
    let start = chain.iter().position(|s| {
        s.is_call
            && matches!(
                s.name.as_str(),
                "JsonObject"
                    | "JSONObject"
                    | "createObjectNode"
                    | "buildJsonObject"
                    | "newObject"
                    | "jsonObjectOf"
                    | "createObjectBuilder"
            )
    });
    let of = chain
        .iter()
        .position(|s| s.is_call && s.name == "of")
        .filter(|i| *i == 1 && chain[0].name == "JsonObject");
    let at = start.or(of)?;
    let mut props: Vec<(String, Value)> = Vec::new();
    let mut add = |name: &Val, value: &Val| {
        if let Val::Str(name) = name {
            props.retain(|(n, _)| n != name);
            let (mut schema, _) = body_schema(schemas, vm, value);
            let missing = |v: &Val| matches!(v, Val::Null | Val::Host(MAYBE, _));
            if schema.get("type").is_some() && value.each().iter().any(missing) {
                schema["nullable"] = json!(true);
            }
            props.push((name.clone(), schema));
        }
    };
    for (i, link) in chain[at..].iter().enumerate() {
        let known = i == 0
            || matches!(
                link.name.as_str(),
                "put" | "accumulate" | "addProperty" | "add" | "set"
            );
        if !known {
            // Something that is no longer the object.
            if !matches!(
                link.name.as_str(),
                "mergeIn" | "copy" | "build" | "deepCopy"
            ) {
                return None;
            }
            continue;
        }
        match link.args.as_slice() {
            [(_, Val::Map(fields))] => {
                for (name, value) in fields {
                    add(&Val::Str(name.clone()), value);
                }
            }
            // Made from text or an object, so its properties are not listed.
            [_] if i == 0 => return Some(json!({"type": "object"})),
            args => {
                for pair in args.chunks(2) {
                    if let [(_, name), (_, value)] = pair {
                        add(name, value);
                    }
                }
            }
        }
    }
    Some(crate::model::object_schema(props, Vec::new()))
}

/// The value written by `gson.toJson(x)`, `mapper.writeValueAsString(x)` and so on.
pub(crate) fn written_json(val: &Val) -> Option<&Val> {
    match val {
        // `json.encode()`
        Val::Sym(s) if s.is_call && s.args.is_empty() => {
            let own = matches!(
                s.name.as_str(),
                "encode" | "encodePrettily" | "toBuffer" | "toString" | "toJson"
            );
            s.recv
                .as_ref()
                .filter(|r| own && matches!(r, Val::Sym(r) if r.is_call))
        }
        Val::Sym(s) if s.is_call => match s.name.as_str() {
            "toJson" | "writeValueAsString" | "encodeToString" | "encodePrettily" | "encode"
            | "toJSONString" | "Serialize" | "SerializeObject" | "writeValueAsBytes"
            | "serialize" => s
                .args
                .iter()
                .map(|(_, v)| v)
                .find(|v| !matches!(v, Val::Type(_))),
            _ => None,
        },
        _ => None,
    }
}

impl Web<'_> {
    /// Answer with a value that stands for a whole response.
    pub fn answer_with(&mut self, vm: &Vm<'_>, val: &Val, style: Style) {
        let replies = answers(&self.schemas, vm, val, style);
        if let Some(now) = self.now() {
            for reply in replies {
                now.answer(reply);
            }
        }
    }

    /// Send a value as the body, with the status set before.
    pub fn send_value(&mut self, vm: &Vm<'_>, val: &Val, status: i64, mime: Option<&str>) {
        let (schema, own) = body_schema(&self.schemas, vm, val);
        if let Some(now) = self.now() {
            now.send(status, mime.unwrap_or(&own), schema);
        }
    }
}

fn one(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val, style: Style) -> Vec<Reply> {
    if let Some(inner) = written_json(val) {
        let (schema, _) = body_schema(schemas, vm, inner);
        return vec![with_body(Some(style.status), JSON, schema)];
    }
    if let Val::Sym(_) = val {
        if let Some(replies) = response(schemas, vm, val) {
            return replies;
        }
        if let Some(schema) = json_object(schemas, vm, val) {
            return vec![with_body(Some(style.status), JSON, schema)];
        }
        if let Some(ty) = vm.type_of(val) {
            return typed(schemas, &ty, style);
        }
        return vec![untold(Some(style.status))];
    }
    match val {
        Val::Null => return style.nothing.map(empty).into_iter().collect(),
        // Text of the request, given back.
        Val::Host(VALUE | MAYBE, _) => return typed(schemas, &Type::plain("String"), style),
        Val::Unknown | Val::Host(..) | Val::Fn(_) => return vec![untold(Some(style.status))],
        _ => {}
    }
    let ty = vm.type_of(val).unwrap_or_default();
    typed(schemas, &ty, style)
}

/// Replies for a declared or known type.
pub(crate) fn typed(schemas: &Schemas<'_>, ty: &Type, style: Style) -> Vec<Reply> {
    let optional = matches!(ty.simple(), "Optional" | "Maybe");
    let inner = unwrap(ty);
    match inner.simple() {
        "" => return vec![untold(Some(style.status))],
        "void" | "Void" | "Unit" | "Nothing" | "Task" | "ValueTask" | "CompletableFuture"
        | "Completable" => {
            return style.nothing.map(empty).into_iter().collect();
        }
        n if is_response(n) => {
            return match inner
                .args
                .last()
                .filter(|t| !matches!(t.simple(), "*" | "Object"))
            {
                Some(body) if !is_wrapper(body.simple()) || !body.args.is_empty() => {
                    typed(schemas, &body.clone(), style)
                }
                _ => vec![untold(Some(style.status))],
            };
        }
        _ => {}
    }
    let schema = schemas.of(&inner);
    let mime = mime_of(&schema, &inner, style.text);
    let mut out = vec![with_body(Some(style.status), &mime, schema)];
    if let Some(status) = style.absent.filter(|_| optional) {
        out.push(untold(Some(status)));
    }
    out
}

/// Types that stand for a whole response.
pub(crate) fn is_response(name: &str) -> bool {
    matches!(
        name,
        "ResponseEntity"
            | "ServerResponse"
            | "Response"
            | "RestResponse"
            | "HttpResponse"
            | "MutableHttpResponse"
            | "IActionResult"
            | "ActionResult"
            | "IResult"
            | "Result"
            | "IHttpActionResult"
            | "HttpResponseMessage"
            | "HttpEntity"
            | "Results"
            | "HttpServerResponse"
            | "ModelAndView"
            | "FullHttpResponse"
    )
}

fn mime_of(schema: &Value, ty: &Type, text: &str) -> String {
    if schema.get("format").is_some_and(|f| f == "binary") {
        return BINARY.to_owned();
    }
    let string = schema.get("type").is_some_and(|t| t == "string")
        && matches!(
            ty.simple(),
            "String" | "string" | "CharSequence" | "GString" | "char"
        );
    if string {
        text.to_owned()
    } else {
        JSON.to_owned()
    }
}

/// The schema of a value sent as a body.
pub(crate) fn body_schema(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val) -> (Value, String) {
    let mut found: Vec<Value> = Vec::new();
    let mut mime = JSON.to_owned();
    for v in val.each() {
        if matches!(v, Val::Null) {
            continue;
        }
        if let Some(inner) = written_json(&v) {
            let (schema, _) = body_schema(schemas, vm, inner);
            found.push(schema);
            continue;
        }
        if let Some(schema) = json_object(schemas, vm, &v) {
            found.push(schema);
            continue;
        }
        // A missing value is no body at all.
        let v = v.present();
        let ty = match &v {
            // `BodyInserters.fromValue(x)`, `Mono.just(x)`, `GenericEntity(x)`.
            Val::Sym(s) if s.is_call && !s.args.is_empty() => {
                let given = s.args.iter().find_map(|(_, a)| match a {
                    Val::Type(t) => Some(t.clone()),
                    _ => None,
                });
                match given {
                    Some(t) => Some(published(vm.type_of(&s.args[0].1), t)),
                    None if s.name.starts_with("from")
                        || s.name.starts_with("just")
                        || s.name == "mapFrom" =>
                    {
                        vm.type_of(&s.args[0].1)
                    }
                    None => vm.type_of(&v),
                }
            }
            other => vm.type_of(other),
        };
        match ty {
            Some(ty) => {
                let schema = schemas.of(&ty);
                mime = mime_of(&schema, &unwrap(&ty), TEXT);
                found.push(schema);
            }
            None => found.push(unknown()),
        }
    }
    if found.is_empty() {
        return (unknown(), mime);
    }
    (crate::model::any_of(found), mime)
}

/// `body(flux, Order.class)`: a list when the publisher gives many.
fn published(publisher: Option<Type>, item: Type) -> Type {
    match publisher {
        Some(p) if is_list(p.simple()) => Type::array(item),
        _ => item,
    }
}

/// Whether a value is the address of a new resource, not a body.
fn is_location(vm: &Vm<'_>, val: &Val) -> bool {
    if let Some(ty) = vm.type_of(val) {
        return matches!(ty.simple(), "URI" | "Uri" | "String" | "URL");
    }
    let names: Vec<Rc<Sym>> = links(val);
    names.iter().any(|s| {
        let n = s.name.to_lowercase();
        n.contains("uri") || n.contains("location") || n.contains("url")
    })
}

struct Built {
    status: Option<i64>,
    dynamic: bool,
    body: Option<(Value, String)>,
    mime: Option<String>,
    also: Vec<Reply>,
}

/// Read a chain that makes a response; `None` when it is some other value.
pub(crate) fn response(schemas: &Schemas<'_>, vm: &Vm<'_>, val: &Val) -> Option<Vec<Reply>> {
    let chain = links(val);
    let first = chain.first()?;
    let start = if first.is_call {
        // A constructor, or a method the class got from its library parent.
        if !makes_response(&first.name) {
            return None;
        }
        0
    } else {
        // `Response.Status.X` and full names have more plain parts.
        let calls = chain.iter().position(|s| s.is_call)?;
        let owner = &chain[calls.checked_sub(1)?];
        if !OWNERS.contains(&owner.name.as_str()) || (calls > 1 && owner.name == "Status") {
            return None;
        }
        calls
    };
    let owner = if start == 0 {
        ""
    } else {
        chain[start - 1].name.as_str()
    };
    let mut out = Built {
        status: None,
        dynamic: false,
        body: None,
        mime: None,
        also: Vec::new(),
    };
    for (i, link) in chain[start..].iter().enumerate() {
        if !link.is_call {
            continue;
        }
        if i == 0 {
            factory(schemas, vm, &mut out, link, owner)?;
        } else {
            step(schemas, vm, &mut out, link);
        }
    }
    let status = if out.dynamic {
        None
    } else {
        Some(out.status.unwrap_or(200))
    };
    // Minimal APIs write what they are given as JSON, strings included.
    let plain = chain[start].name.as_str();
    if matches!(owner, "Results" | "TypedResults") && !matches!(plain, "Text" | "Content") {
        if let Some((_, mime)) = out.body.as_mut().filter(|(_, m)| m == TEXT) {
            *mime = JSON.to_owned();
        }
    }
    let mut replies = vec![match out.body {
        Some((schema, mime)) => with_body(status, &out.mime.unwrap_or(mime), schema),
        None => Reply {
            status,
            mime: None,
            schema: None,
            unknown: false,
        },
    }];
    replies.extend(out.also);
    Some(replies)
}

/// Names that make a response without a class in front of them.
fn makes_response(name: &str) -> bool {
    if status_named(name).is_some() && !name.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        return true;
    }
    matches!(
        name,
        "ResponseEntity"
            | "Response"
            | "HttpResponse"
            | "HttpResponseMessage"
            | "HttpResult"
            | "HttpError"
            | "ObjectResult"
            | "JsonResult"
            | "ContentResult"
            | "StatusCodeResult"
            | "FileContentResult"
            | "FileStreamResult"
            | "RedirectResult"
            | "StatusCode"
            | "Content"
            | "Json"
            | "File"
            | "PhysicalFile"
            | "View"
            | "Page"
            | "PartialView"
            | "Problem"
            | "ValidationProblem"
            | "status"
            | "RedirectToAction"
            | "RedirectToRoute"
            | "RedirectToPage"
            | "LocalRedirect"
            | "RedirectPermanent"
            | "Challenge"
            | "ResponseMessage"
            | "CreateResponse"
            | "CreateErrorResponse"
            | "TextResponse"
            | "HtmlResponse"
            | "JsonResponse"
            | "FileResponse"
            | "RedirectResponse"
            | "EmptyResponse"
    ) || result_class(name).is_some()
}

/// `OkObjectResult`, `NotFoundResult`: the status in a C# result class's name.
fn result_class(name: &str) -> Option<i64> {
    let plain = name.strip_suffix("Result")?;
    let plain = plain.strip_suffix("Object").unwrap_or(plain);
    match plain {
        "CreatedAtAction" | "CreatedAtRoute" => Some(201),
        "AcceptedAtAction" | "AcceptedAtRoute" => Some(202),
        other => status_named(other).filter(|n| *n != 302),
    }
}

/// The last argument that is a body, after the ones naming a route or address.
fn last_value(link: &Sym) -> Option<&Val> {
    link.args
        .iter()
        .find(|(n, _)| {
            matches!(
                n.as_deref(),
                Some("value" | "data" | "content" | "body" | "entity" | "error")
            )
        })
        .or_else(|| link.args.iter().rev().find(|(n, _)| n.is_none()))
        .map(|(_, v)| v)
}

fn factory(
    schemas: &Schemas<'_>,
    vm: &Vm<'_>,
    out: &mut Built,
    link: &Sym,
    owner: &str,
) -> Option<()> {
    let name = link.name.as_str();
    let arg = |i: usize| link.args.get(i).map(|(_, v)| v);
    let named = |n: &str| {
        link.args
            .iter()
            .find(|(k, _)| k.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(n)))
            .map(|(_, v)| v)
    };
    let text_schema = json!({"type": "string"});
    let count = link.args.len();
    let give = |out: &mut Built, v: Option<&Val>| {
        if let Some(v) = v.filter(|v| !matches!(v, Val::Null)) {
            out.body = Some(body_schema(schemas, vm, v));
        }
    };
    for (_, v) in &link.args {
        if let Val::Str(s) = v {
            if s.contains('/') && !s.contains([' ', '{']) && !s.starts_with(['/', 'h']) {
                out.mime = mime_named(s);
            }
        }
        if let Val::Sym(s) = v {
            if !s.is_call && count > 1 {
                out.mime = mime_named(&s.name).or(out.mime.take());
            }
        }
    }
    match name {
        // `status(n)`, `status(n, body)`, `new ResponseEntity<>(body, headers, status)`.
        "status" | "statusCode" | "StatusCode" | "StatusCodeResult" | "withStatus" | "Status" => {
            out.status = arg(0).and_then(status_of);
            out.dynamic = out.status.is_none();
            if name != "StatusCodeResult" {
                // JAX-RS takes a reason phrase here.
                give(
                    out,
                    arg(1).filter(|v| owner != "Response" || !matches!(v, Val::Str(_))),
                );
            }
        }
        "ResponseEntity" | "HttpResult" | "HttpError" | "HttpResponse" => {
            let statuses: Vec<i64> = link.args.iter().filter_map(|(_, v)| status_of(v)).collect();
            out.status = statuses.first().copied();
            out.dynamic = out.status.is_none() && name == "ResponseEntity";
            give(out, arg(0).filter(|v| status_of(v).is_none()));
        }
        "Response" | "HttpResponseMessage" => {
            out.status = arg(0).and_then(status_of);
            out.dynamic = out.status.is_none() && count > 0;
        }
        "CreateResponse" | "CreateErrorResponse" => {
            out.status = arg(0).and_then(status_of);
            out.dynamic = out.status.is_none();
            give(out, arg(1));
        }
        "of" | "ofNullable" | "ofOptional" => {
            give(out, arg(0));
            out.also.push(empty(404));
        }
        "ofProblemDetail" => {
            out.dynamic = true;
            out.body = Some((problem(false), "application/problem+json".to_owned()));
        }
        "Json" | "json" | "JsonResult" | "JsonResponse" | "AsJson" => {
            out.status = named("statusCode").and_then(status_of);
            give(out, arg(0));
            out.mime = Some(JSON.to_owned());
        }
        "Text" | "Content" | "ContentResult" | "TextResponse" | "Bytes" => {
            let status = arg(0).and_then(status_of);
            if name == "Content" && status.is_some() {
                out.status = status;
                give(out, arg(1));
            } else {
                out.status = named("statusCode").and_then(status_of);
                let binary = json!({"type": "string", "format": "binary"});
                out.body = Some(if name == "Bytes" {
                    (binary, BINARY.to_owned())
                } else {
                    (text_schema, TEXT.to_owned())
                });
            }
        }
        "File"
        | "PhysicalFile"
        | "Stream"
        | "FileContentResult"
        | "FileStreamResult"
        | "FileResponse"
        | "PhysicalFileHttpResult"
        | "VirtualFile" => {
            out.body = Some((
                json!({"type": "string", "format": "binary"}),
                BINARY.to_owned(),
            ));
        }
        "View" | "Page" | "PartialView" | "HtmlResponse" | "RazorSlice" | "Html" => {
            out.body = Some((text_schema, HTML.to_owned()));
        }
        "Problem" => {
            out.status = named("statusCode")
                .and_then(status_of)
                .or_else(|| {
                    link.args.iter().find_map(|(_, v)| match v {
                        Val::Int(n) => Some(*n),
                        _ => None,
                    })
                })
                .or(Some(500));
            out.mime = None;
            out.body = Some((problem(false), "application/problem+json".to_owned()));
        }
        "ValidationProblem" => {
            out.status = named("statusCode").and_then(status_of).or(Some(400));
            out.mime = None;
            out.body = Some((problem(true), "application/problem+json".to_owned()));
        }
        "RedirectToAction" | "RedirectToRoute" | "RedirectToPage" | "LocalRedirect"
        | "RedirectResult" | "RedirectResponse" | "Redirect" | "redirect" => {
            let asked = link.args.iter().find_map(|(_, v)| status_of(v));
            let flag = |n: &str, i: usize| {
                let at = link.args.get(i).filter(|(k, _)| k.is_none());
                matches!(named(n).or(at.map(|(_, v)| v)), Some(Val::Bool(true)))
            };
            let kind = redirect(flag("permanent", 1), flag("preserveMethod", 2));
            out.status = asked.or(Some(kind));
            out.mime = None;
        }
        "RedirectPermanent" => out.status = Some(301),
        "Challenge" => out.status = Some(401),
        "ObjectResult" => {
            out.status = named("StatusCode").and_then(status_of);
            give(out, arg(0));
        }
        "ResponseMessage" => {
            let inner = arg(0).and_then(|v| response(schemas, vm, v))?;
            let first = inner.first()?;
            out.status = first.status;
            out.body = first.schema.clone().zip(first.mime.clone());
        }
        "EmptyResponse" => out.status = Some(204),
        "builder" | "newBuilder" => {}
        _ => {
            let status = status_named(name).or_else(|| result_class(name))?;
            out.status = Some(status);
            let csharp = name.starts_with(char::is_uppercase);
            let value = match status {
                201 | 202 if csharp && count > 1 => last_value(link),
                201 | 202 if csharp && name.contains("At") => None,
                201 | 202 => arg(0).filter(|v| {
                    // Only Micronaut's and Play's `created` take the body itself.
                    let body_first = matches!(owner, "HttpResponse" | "Results" | "") && !csharp;
                    let text = vm.type_of(v).is_some_and(|t| t.simple() == "String");
                    (body_first && text) || !is_location(vm, v)
                }),
                301..=308 | 204 => None,
                _ => arg(0),
            };
            if matches!(status, 301..=308) {
                out.mime = None;
            }
            give(out, value);
        }
    }
    Some(())
}

/// The status of a redirect that is for good, or that keeps the method.
pub(crate) fn redirect(permanent: bool, same_method: bool) -> i64 {
    match (permanent, same_method) {
        (true, true) => 308,
        (true, false) => 301,
        (false, true) => 307,
        (false, false) => 302,
    }
}

/// A later call of the chain.
fn step(schemas: &Schemas<'_>, vm: &Vm<'_>, out: &mut Built, link: &Sym) {
    let arg = link.args.first().map(|(_, v)| v);
    match link.name.as_str() {
        "status" | "statusCode" | "code" | "setStatus" | "setStatusCode" | "withStatus" => {
            out.status = arg.and_then(status_of);
            out.dynamic = out.status.is_none();
        }
        "body" | "bodyValue" | "bodyValueAndAwait" | "bodyAndAwait" | "entity" | "json"
        | "withBody" | "Body" | "WithModel" | "AsJson" | "render" | "renderAndAwait"
        | "sendFile" => {
            if link.name.starts_with("render") {
                out.body = Some((json!({"type": "string"}), HTML.to_owned()));
                return;
            }
            // `body(publisher, Order.class)` and `body<Order>(flow)`.
            let item = link
                .args
                .iter()
                .find_map(|(_, v)| match v {
                    Val::Type(t) => Some(t.clone()),
                    _ => None,
                })
                .or_else(|| link.types.first().cloned());
            // `ServerResponse.ok().json()` only names the media type.
            let Some(arg) = arg else {
                out.mime = Some(JSON.to_owned());
                return;
            };
            out.body = match item {
                Some(item) => {
                    let ty = published(vm.type_of(arg), item);
                    let schema = schemas.of(&ty);
                    Some((schema, JSON.to_owned()))
                }
                None if matches!(arg, Val::Null) => None,
                None => {
                    let (schema, mime) = body_schema(schemas, vm, arg);
                    // Http4k: a string body has no type of its own.
                    Some((schema, mime))
                }
            };
        }
        "with" | "of" => {
            // Http4k: `Response(OK).with(lens of order)`.
            for (_, v) in &link.args {
                if let Val::Sym(s) = v {
                    if let Some((_, v)) = s.args.first().filter(|_| s.name == "of") {
                        out.body = Some(body_schema(schemas, vm, v));
                    }
                }
            }
        }
        "contentType" | "type" | "setContentType" | "ContentType" | "AsContentType" | "as" => {
            let given = arg.and_then(Val::word).and_then(|w| mime_named(&w));
            out.mime = given.or(out.mime.take());
        }
        "header" | "setHeader" | "putHeader" | "WithHeader" => {
            let is_type = arg.and_then(Val::word).is_some_and(|w| {
                w.replace(['-', '_'], "")
                    .eq_ignore_ascii_case("contenttype")
            });
            if is_type {
                let given = link.args.get(1).and_then(|(_, v)| v.word());
                out.mime = given.and_then(|w| mime_named(&w)).or(out.mime.take());
            }
        }
        "html" | "text" | "xml" => out.mime = mime_named(&link.name),
        _ => {}
    }
}

/// Whether a schema leaves open what is inside.
fn loose(schema: &Value) -> bool {
    if is_unknown_schema(schema) {
        return true;
    }
    if let Some(items) = schema.get("items") {
        return loose(items);
    }
    if let Some(values) = schema.get("additionalProperties") {
        return loose(values);
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("object") => schema.get("properties").is_none(),
        Some(_) => false,
        None => ["$ref", "anyOf", "enum"]
            .iter()
            .all(|k| schema.get(k).is_none()),
    }
}

/// Give successful replies the declared type: always when the code does not tell
/// their body, and with `certain` also when a value was seen, because the
/// compiler holds that value to the type.
pub(crate) fn refine(replies: &mut Vec<Reply>, declared: Vec<Reply>, certain: bool) {
    let Some(known) = declared
        .into_iter()
        .find(|r| r.schema.as_ref().is_some_and(|s| !is_unknown_schema(s)))
    else {
        return;
    };
    if replies.is_empty() {
        replies.push(known);
        return;
    }
    // A text may hold the JSON the code wrote into it.
    let exact = certain
        && known
            .schema
            .as_ref()
            .is_some_and(|s| !loose(s) && *s != json!({"type": "string"}));
    let mut left = false;
    for r in replies.iter_mut() {
        let good = r.status.is_none_or(|s| (200..300).contains(&s) && s != 204);
        if good && r.unknown {
            r.schema.clone_from(&known.schema);
            if r.mime.is_none() {
                r.mime.clone_from(&known.mime);
            }
            r.unknown = false;
        } else if good && exact && r.schema.is_some() {
            r.schema.clone_from(&known.schema);
        }
        left |= good;
    }
    if !left {
        replies.push(known);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_classes_carry_their_status() {
        assert_eq!(result_class("OkObjectResult"), Some(200));
        assert_eq!(result_class("CreatedAtActionResult"), Some(201));
        assert_eq!(result_class("NotFoundResult"), Some(404));
        assert_eq!(result_class("SearchResult"), None);
    }

    #[test]
    fn a_declared_type_fills_only_good_replies() {
        let mut replies = vec![untold(Some(200)), untold(Some(404))];
        refine(
            &mut replies,
            vec![with_body(Some(200), JSON, json!({"type": "integer"}))],
            true,
        );
        assert_eq!(replies[0].schema, Some(json!({"type": "integer"})));
        assert!(replies[1].unknown);
    }
}
