//! What the bodies of Swift handlers take and answer.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::{json, Value};

use super::schema::{metatype, LATER};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::K;
use crate::langs::tokens::out::{
    binary, status_code, text, Login, Of, BYTES, FORM, HTML, JSON, MULTIPART, TEXT,
};
use crate::langs::tokens::scan::{called, Body, Scan};
use crate::langs::tokens::syn::{Arg, Func, Toks, Ty, E, X};
use crate::model::{self, Place, Request, Scheme};

const CARRIERS: &[&str] = &[
    "Request",
    "RouterRequest",
    "RouterResponse",
    "HTTPRequest",
    "HTTPResponse",
    "Response",
    "HBRequest",
    "HBResponse",
    "ServerRequest",
    "ServerResponse",
];
/// Answers that say themselves what they hold.
const ANSWERS: &[&str] = &[
    "Response",
    "HBResponse",
    "EditedResponse",
    "HBEditedResponse",
    "ClientResponse",
    "HTTPResponse",
    "ResponseGenerator",
    "HBResponseGenerator",
    "ResponseEncodable",
    "AsyncResponseEncodable",
    "ResponseCodable",
    "ServerSentEvents",
];
const STATUSES: &[&str] = &[
    "HTTPStatus",
    "HTTPResponseStatus",
    "Status",
    "HTTPStatusCode",
];

pub(super) struct SwiftBody {
    /// The parameters of the path.
    pub names: Vec<String>,
    /// What the handler is declared to give.
    pub ret: Option<Ty>,
    /// Whether it asks for somebody to be logged in.
    pub required: Cell<bool>,
    /// How many parameters of the path were taken in order.
    next: Cell<usize>,
}

/// A value of the body whose type nothing says; a form holds only text.
fn held(mime: &str) -> Value {
    if mime == FORM {
        text()
    } else {
        model::unknown_schema()
    }
}

fn last_of(x: &X) -> String {
    match &x.e {
        E::Dot(_, name, _) => name.to_string(),
        E::Name(parts, _) => parts.last().map(ToString::to_string).unwrap_or_default(),
        E::Call(f, _) => last_of(f),
        _ => String::new(),
    }
}

fn first_of(x: &X) -> String {
    match &x.e {
        E::Name(parts, _) => parts[0].to_string(),
        E::Dot(Some(b), ..) | E::Call(b, _) | E::Index(b, _) => first_of(b),
        _ => String::new(),
    }
}

/// Whether an expression belongs to the response and not to the request.
fn outgoing(x: &X) -> bool {
    let first = first_of(x).to_ascii_lowercase();
    first.starts_with("res") && !first.starts_with("rest")
        || x.path().is_some_and(|p| p.contains(".response"))
}

fn label<'a>(args: &'a [Arg], name: &str) -> Option<&'a X> {
    args.iter()
        .find(|a| a.label.as_deref() == Some(name))
        .map(|a| &a.v)
}

fn type_in(args: &[Arg]) -> Option<Ty> {
    args.iter().find_map(|a| metatype(&a.v))
}

/// The name of a header: text, `.contentType` or `HTTPField.Name("x")`.
fn header_name(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    if let Some(t) = s.text(x) {
        return Some(t);
    }
    match &x.e {
        E::Call(_, args) => args.first().and_then(|a| header_name(s, &a.v)),
        E::Not(x) => header_name(s, x),
        E::Dot(_, name, _) => {
            // `.contentType` stands for `content-type`.
            let mut out = String::new();
            for c in name.chars() {
                if c.is_ascii_uppercase() && !out.is_empty() {
                    out.push('-');
                }
                out.push(c.to_ascii_lowercase());
            }
            Some(out)
        }
        _ => None,
    }
}

fn mime_of(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    if let Some(t) = s.text(x) {
        let plain = t
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return match plain.as_str() {
            "json" => Some(JSON.to_owned()),
            "html" => Some(HTML.to_owned()),
            _ => plain.contains('/').then_some(plain),
        };
    }
    let known = match last_of(x).to_ascii_lowercase().as_str() {
        "json" | "applicationjson" | "jsonapi" => JSON,
        "html" | "texthtml" => HTML,
        "plaintext" | "text" | "textplain" => TEXT,
        "formdata" | "multipart" => MULTIPART,
        "urlencodedform" | "urlencoded" | "applicationurlencoded" => FORM,
        "xml" => "application/xml",
        "css" => "text/css",
        "csv" => "text/csv",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpeg" => "image/jpeg",
        "binary" | "applicationoctetstream" => BYTES,
        _ => return None,
    };
    Some(known.to_owned())
}

/// The body of an error in Vapor.
fn abort() -> Value {
    json!({"type": "object", "properties": {
        "error": {"type": "boolean"}, "reason": {"type": "string"}
    }, "required": ["error", "reason"]})
}

/// Whether a type has an uploaded file in it.
fn holds_file(s: &Scan<'_, '_>, ty: &Ty, file: u32, depth: u32) -> bool {
    let inner = s.sink.unwrapped(ty, file);
    if inner.find(&["File"]).is_some() {
        return true;
    }
    let props = if depth < 5 {
        s.sink.props_of(&inner, file)
    } else {
        None
    };
    props.is_some_and(|(all, file)| {
        all.iter().any(|p| match &p.of {
            Of::Ty(t) => holds_file(s, t, file, depth + 1),
            _ => false,
        })
    })
}

impl SwiftBody {
    pub fn new(names: Vec<String>, f: &Func) -> Self {
        let ret = f.ret.as_ref().map(|t| t.inside(LATER).clone());
        Self {
            names,
            ret: ret.filter(|t| !t.name.is_empty() && !t.is(&["Void", "()"])),
            required: Cell::new(false),
            next: Cell::new(0),
        }
    }

    // ----- the request -----

    /// One value by its key: `req.query["page"]`, `req.content[Int.self, at: "n"]`.
    fn index(&self, s: &mut Scan<'_, '_>, base: &X, args: &[Arg]) {
        let key = label(args, "at")
            .and_then(|x| s.text(x))
            .or_else(|| args.first().and_then(|a| s.text(&a.v)));
        let ty = type_in(args);
        let who = last_of(base);
        match (&*who, &key) {
            ("query" | "queryParameters" | "queryParams", Some(k)) => {
                s.param(Place::Query, k, ty.as_ref(), false);
            }
            ("parameters" | "urlVariables", Some(k)) => {
                s.param(Place::Path, k.trim_start_matches(':'), ty.as_ref(), true);
            }
            ("content", Some(k)) => {
                let schema = self.typed(s, ty.as_ref());
                s.field(JSON, k, schema);
            }
            ("cookies", Some(k)) if !outgoing(base) => s.param(Place::Cookie, k, None, false),
            ("headers", _) if !outgoing(base) => {
                if let Some(k) = args.first().and_then(|a| header_name(s, &a.v)) {
                    s.param(Place::Header, &k, None, false);
                }
            }
            // `request.body?.asJSON?["name"]`
            ("asJSON", Some(k)) => s.field(JSON, k, model::unknown_schema()),
            ("asURLEncoded", Some(k)) => s.field(FORM, k, text()),
            (_, Some(k)) => {
                let kind = self.body_of(s, &s.origin(base));
                if let Some(mime) = kind {
                    s.field(mime, k, held(mime));
                }
            }
            _ => {}
        }
    }

    fn typed(&self, s: &mut Scan<'_, '_>, ty: Option<&Ty>) -> Value {
        match ty {
            Some(ty) => s.sink.schema(ty, s.l.file),
            None => model::unknown_schema(),
        }
    }

    /// A value of the request whose type stands at the variable.
    fn told(&self, s: &mut Scan<'_, '_>, ty: &Ty, v: &X) {
        let (on, args) = match &v.e {
            E::Index(base, args) => (base, args),
            E::Call(f, args) => match &f.e {
                E::Dot(Some(base), name, _) if matches!(&**name, "get" | "decode") => (base, args),
                _ => return,
            },
            _ => return,
        };
        if type_in(args).is_some() || outgoing(on) {
            return;
        }
        let key = label(args, "at").or_else(|| args.first().map(|a| &a.v));
        let key = key.and_then(|x| s.text(x));
        match (last_of(on).as_str(), key) {
            ("content", Some(k)) => {
                let schema = s.sink.schema(ty, s.l.file);
                s.field(JSON, &k, schema);
            }
            ("content", None) => {
                let schema = s.sink.schema(ty, s.l.file);
                s.take(JSON, schema);
            }
            ("query", Some(k)) => s.param(Place::Query, &k, Some(ty.inside(&["?"])), false),
            ("query", None) => self.query(s, ty),
            // `let order: Order = try request.decode()`
            (who, None) if s.fw == "perfect" && who.starts_with("req") => {
                let schema = s.sink.schema(ty, s.l.file);
                s.take(JSON, schema);
            }
            _ => {}
        }
    }

    /// A whole query as the fields of a type.
    fn query(&self, s: &mut Scan<'_, '_>, ty: &Ty) {
        let all = s.sink.params_of(ty, Place::Query, s.l.file);
        for p in all.unwrap_or_default() {
            s.param_as(Place::Query, &p.name, p.schema, p.required);
        }
    }

    /// What Vapor answers when a value cannot be decoded.
    fn unreadable(&self, s: &mut Scan<'_, '_>) {
        if s.fw == "vapor" {
            s.answer(400, Some(JSON), Some(abort()));
        }
    }

    fn asks(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, _, args)) = called(x) else {
            return false;
        };
        // The answer of another service is not what is asked here.
        if on.is_some_and(outgoing) {
            return false;
        }
        let who = on.map(last_of).unwrap_or_default();
        let ty = type_in(args);
        let plain = args
            .iter()
            .find(|a| a.label.is_none())
            .and_then(|a| s.text(&a.v));
        let at = label(args, "at")
            .or_else(|| label(args, "name"))
            .and_then(|x| s.text(x));
        let key = plain.or(at);
        match (&*who, name, &key) {
            ("parameters", "get" | "require" | "getCatchall", Some(k)) => {
                s.param(Place::Path, k, ty.as_ref(), true);
            }
            ("parameters", "next", _) => {
                let n = self.next.get();
                self.next.set(n + 1);
                if let Some(k) = self.names.get(n) {
                    s.param(Place::Path, k, ty.as_ref(), true);
                }
            }
            ("query" | "queryParameters", "get" | "require" | "getAll", Some(k)) => {
                let required =
                    name == "require" || (who == "query" && name == "get" && ty.is_some());
                s.param(Place::Query, k, ty.as_ref(), required);
            }
            ("query" | "uri" | "queryParameters", "decode" | "decodeQuery", _) => {
                if let Some(ty) = ty {
                    self.query(s, &ty);
                    self.unreadable(s);
                }
            }
            ("content", "get", Some(k)) => {
                let schema = self.typed(s, ty.as_ref());
                s.field(JSON, k, schema);
                self.unreadable(s);
            }
            ("content", "decode", _) => {
                let schema = self.typed(s, ty.as_ref());
                let mime = label(args, "as").and_then(|x| mime_of(s, x));
                // Only a form can carry a file.
                let file = ty.as_ref().is_some_and(|t| holds_file(s, t, s.l.file, 0));
                let usual = if file { MULTIPART } else { JSON };
                s.take(mime.as_deref().unwrap_or(usual), schema);
                self.unreadable(s);
            }
            ("headers", "first" | "contains", _) => {
                if let Some(k) = label(args, "name").and_then(|x| header_name(s, x)) {
                    s.param(Place::Header, &k, None, false);
                }
            }
            ("auth", "require", _) | (_, "requireIdentity", _) => self.required.set(true),
            ("jwt", "verify", _) => s.out.logins.push(Login::Needs(vec![Scheme::Bearer])),
            (_, "param", Some(k)) if s.fw == "perfect" => {
                if s.methods
                    .iter()
                    .any(|m| m == "POST" || m == "PUT" || m == "PATCH")
                {
                    s.field(FORM, k, text());
                } else {
                    s.param(Place::Query, k, None, false);
                }
            }
            (_, "header", _) if s.fw == "perfect" => {
                if let Some(k) = args.first().and_then(|a| header_name(s, &a.v)) {
                    s.param(Place::Header, &k, None, false);
                }
            }
            (_, "decode" | "read", _) => return self.decodes(s, on, args, ty),
            (_, "collect" | "drain" | "readString" | "collectBody" | "readData", _)
                if who == "body" || who.starts_with("req") =>
            {
                self.raw(s);
            }
            _ => return false,
        }
        true
    }

    /// `request.decode(as: T.self, context: c)`, `request.read(as: T.self)`,
    /// `JSONDecoder().decode(T.self, from: body)`.
    fn decodes(&self, s: &mut Scan<'_, '_>, on: Option<&X>, args: &[Arg], ty: Option<Ty>) -> bool {
        let Some(ty) = ty else { return false };
        let who = on.map(last_of).unwrap_or_default();
        let from = label(args, "from").map(|x| s.origin(x));
        let request = who.starts_with("req")
            || from.as_ref().is_some_and(|x| {
                let mut found = false;
                crate::langs::tokens::syn::walk(x, &mut |x| {
                    let name = last_of(x);
                    found |=
                        name.starts_with("req") || name.contains("body") || name.contains("Body");
                });
                found
            });
        if !request {
            return false;
        }
        let mime = if who.contains("URLEncoded") {
            FORM
        } else if who.contains("Multipart") || who.contains("FormData") {
            MULTIPART
        } else {
            JSON
        };
        let schema = s.sink.schema(&ty, s.l.file);
        s.take(mime, schema);
        true
    }

    fn raw(&self, s: &mut Scan<'_, '_>) {
        if matches!(s.out.request, Request::None) {
            s.out.request = Request::Unknown;
        }
    }

    /// Reading without a call: `req.headers.bearerAuthorization`.
    fn member(&self, s: &mut Scan<'_, '_>, base: &X, name: &str) {
        match name {
            "bearerAuthorization" | "bearer" if last_of(base) == "headers" => {
                s.out.logins.push(Login::Needs(vec![Scheme::Bearer]));
            }
            "basicAuthorization" | "basic" if last_of(base) == "headers" => {
                s.out.logins.push(Login::Needs(vec![Scheme::Basic]));
            }
            "asJSON" => s.take(JSON, model::unknown_schema()),
            "asURLEncoded" => s.take(FORM, model::unknown_schema()),
            "asMultiPart" | "postFileUploads" => s.take(MULTIPART, model::unknown_schema()),
            "asText" => s.take(TEXT, text()),
            "asRaw" | "postBodyString" | "postBodyBytes" => self.raw(s),
            "postParams" => s.take(FORM, model::unknown_schema()),
            "string" | "data" if last_of(base) == "body" && !outgoing(base) => self.raw(s),
            _ => {}
        }
    }

    // ----- the response -----

    fn status_in(&self, s: &Scan<'_, '_>, args: &[Arg]) -> Vec<i64> {
        label(args, "status")
            .map(|x| s.statuses(x))
            .unwrap_or_default()
    }

    /// The media type a value for `headers:` sets.
    fn headers(&self, s: &Scan<'_, '_>, args: &[Arg]) -> Option<String> {
        let x = s.origin(label(args, "headers")?);
        let pairs: Vec<(X, X)> = match &x.e {
            E::Map(pairs) => pairs.clone(),
            E::Call(_, inner) => inner.iter().find_map(|a| match &a.v.e {
                E::Map(pairs) => Some(pairs.clone()),
                E::List(all) => Some(
                    all.iter()
                        .filter_map(|x| match &x.e {
                            E::Tuple(two) if two.len() == 2 => {
                                Some((Rc::clone(&two[0]), Rc::clone(&two[1])))
                            }
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            })?,
            _ => return None,
        };
        pairs
            .iter()
            .find(|(k, _)| {
                header_name(s, k).is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
            })
            .and_then(|(_, v)| mime_of(s, v))
    }

    fn make(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let status = self.status_in(s, args);
        let mime = self.headers(s, args);
        let schema = label(args, "response").map(|x| s.schema(x));
        let body = label(args, "body").map(|x| self.content(s, x, mime.as_deref()));
        let schema = schema.or(body.flatten());
        s.fresh(&status, mime.as_deref(), schema);
    }

    /// The schema of `.init(string: x)` and other bodies.
    fn content(&self, s: &mut Scan<'_, '_>, x: &X, mime: Option<&str>) -> Option<Value> {
        let x = s.origin(x);
        let inner = match &x.e {
            E::Call(_, args) => args.first().map(|a| Rc::clone(&a.v)),
            _ => Some(Rc::clone(&x)),
        }?;
        let known = s
            .text(&inner)
            .as_deref()
            .and_then(crate::langs::tokens::scan::literal_json);
        Some(match (known, mime) {
            (Some(schema), _) => schema,
            (None, Some(JSON)) => model::unknown_schema(),
            (None, Some(m)) if m.starts_with("image/") || m == BYTES => binary(),
            _ => text(),
        })
    }

    fn redirect(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let usual = if s.fw == "kitura" { 302 } else { 303 };
        let how = ["type", "redirectType", "status"]
            .iter()
            .find_map(|l| label(args, l))
            .map(last_of);
        let code = match how.as_deref() {
            Some("permanent") => 301,
            Some("found") => 302,
            Some("temporary") => 307,
            Some("permanentPost" | "permanentRedirect") => 308,
            Some(other) => status_code(other).unwrap_or(usual),
            None => usual,
        };
        s.fresh(&[code], None, None);
    }

    /// Gives whether the call was about the answer.
    fn answers(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, _, args)) = called(x) else {
            return false;
        };
        let who = on.map(last_of).unwrap_or_default();
        let first = args.first().map(|a| Rc::clone(&a.v));
        match name {
            "Abort" => {
                for code in first.map(|x| s.statuses(&x)).unwrap_or_default() {
                    s.answer(code, Some(JSON), Some(abort()));
                }
            }
            "HTTPError" | "HBHTTPError" => {
                let codes = first.map(|x| s.statuses(&x)).unwrap_or_default();
                let error = json!({"type": "object", "properties": {"error": {
                    "type": "object", "properties": {"message": {"type": "string"}}
                }}});
                let told = label(args, "message").is_some();
                for code in codes {
                    let schema = told.then(|| error.clone());
                    s.answer(code, told.then_some(JSON), schema);
                }
            }
            "Response" | "HBResponse" | "EditedResponse" | "HBEditedResponse" if on.is_none() => {
                self.make(s, args);
            }
            "init" if who == "Response" => self.make(s, args),
            "encodeResponse" | "response" if label(args, "status").is_some() => {
                let status = self.status_in(s, args);
                let schema = on.map(|x| s.schema(x));
                s.fresh(&status, Some(JSON), schema);
            }
            "encode" if who == "content" => {
                let schema = first.map(|x| s.schema(&x));
                let mime = label(args, "as").and_then(|x| mime_of(s, x));
                s.set_mime(mime.as_deref().unwrap_or(JSON));
                s.set_schema(schema.unwrap_or_else(model::unknown_schema));
            }
            "redirect" => self.redirect(s, args),
            "render" if who == "view" || who.starts_with("res") => {
                s.set_mime(HTML);
                s.set_schema(text());
            }
            "streamFile" | "asyncStreamFile" => s.fresh(&[], Some(BYTES), Some(binary())),
            "add" | "replaceOrAdd" | "setHeader" | "addHeader" | "append" | "setType" => {
                self.set_header(s, name, args);
            }
            "status" if who.starts_with("res") => {
                let codes = first.map(|x| s.statuses(&x)).unwrap_or_default();
                s.set_status(&codes);
            }
            "send" if s.fw == "kitura" => self.sends(s, args),
            "setBody" | "appendBody" => {
                let json = label(args, "json").map(|x| s.schema(x));
                match json {
                    Some(schema) => {
                        s.set_mime(JSON);
                        s.set_schema(schema);
                    }
                    None => {
                        let mime = s.drafts.first().and_then(|d| d.mime.clone());
                        let schema = first.and_then(|x| self.content(s, &x, mime.as_deref()));
                        s.set_schema(schema.unwrap_or_else(text));
                    }
                }
            }
            "completed" if s.fw == "perfect" => {
                let status = self.status_in(s, args);
                s.set_status(&status);
                if s.drafts.iter().all(|d| d.status.is_none()) {
                    s.set_status(&[200]);
                }
                s.send();
            }
            _ => return false,
        }
        true
    }

    fn set_header(&self, s: &mut Scan<'_, '_>, name: &str, args: &[Arg]) {
        let key = label(args, "name").or_else(|| args.first().map(|a| &a.v));
        let is = name == "setType"
            || key
                .and_then(|x| header_name(s, x))
                .is_some_and(|k| k.eq_ignore_ascii_case("content-type"));
        let value = label(args, "value").or_else(|| args.last().map(|a| &a.v));
        if let (true, Some(mime)) = (is, value.and_then(|x| mime_of(s, x))) {
            s.set_mime(&mime);
        }
    }

    /// Kitura's `response.send(..)` in its many forms.
    fn sends(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let Some(first) = args.first() else { return };
        match first.label.as_deref() {
            Some("status") => {
                let codes = s.statuses(&first.v);
                s.set_status(&codes);
            }
            Some("json" | "jsonp") => {
                let schema = s.schema(&first.v);
                s.set_mime(JSON);
                s.set_schema(schema);
            }
            Some("fileName" | "data" | "download") => {
                s.set_mime(BYTES);
                s.set_schema(binary());
            }
            _ => {
                let schema = s.schema(&first.v);
                let shape = schema.get("type").and_then(Value::as_str);
                if shape != Some("string") && !model::is_unknown_schema(&schema) {
                    s.set_mime(JSON);
                }
                s.set_schema(schema);
            }
        }
    }

    /// The value a handler gives, by its type or else by how it is written.
    fn value(&self, s: &mut Scan<'_, '_>, x: &X, depth: u32) {
        if depth > 6 {
            return;
        }
        if let Some((_, name, _, args)) = called(x) {
            let inner = match name {
                "transform" => label(args, "to"),
                "future" | "makeSucceededFuture" | "makeCompletedFuture" => args
                    .iter()
                    .find(|a| a.label.as_deref() != Some("error"))
                    .map(|a| &a.v),
                _ => None,
            };
            if let Some(inner) = inner {
                self.value(s, &Rc::clone(inner), depth + 1);
                return;
            }
        }
        let ty = s.ty(x).map(|t| t.inside(LATER).clone());
        let short = matches!(&x.e, E::Dot(None, ..))
            || x.path()
                .is_some_and(|p| STATUSES.iter().any(|w| p.contains(w)));
        let wanted = self.ret.as_ref().or(ty.as_ref());
        if short || wanted.is_some_and(|t| t.is(STATUSES)) {
            let codes = s.statuses(x);
            if !codes.is_empty() {
                s.set_status(&codes);
                s.send();
            } else if wanted.is_some_and(|t| t.is(STATUSES)) {
                s.unclear(None);
            }
            return;
        }
        // What was put together before is the answer.
        let begun = s
            .drafts
            .iter()
            .any(|d| !d.sent && (d.schema.is_some() || d.mime.is_some()));
        let made = ty.as_ref().is_some_and(|t| t.is(ANSWERS))
            || matches!(
                called(&s.origin(x)),
                Some((
                    _,
                    "Response"
                        | "EditedResponse"
                        | "HBResponse"
                        | "redirect"
                        | "encodeResponse"
                        | "render"
                        | "streamFile"
                        | "asyncStreamFile",
                    ..
                ))
            );
        if made
            || (begun
                && self
                    .ret
                    .as_ref()
                    .is_none_or(|t| t.is(ANSWERS) || t.is(&["View"])))
        {
            s.send();
            return;
        }
        let declared = self.ret.clone().filter(|t| !t.is(ANSWERS));
        let ty = declared.or(ty);
        let (mime, schema) = match &ty {
            Some(t) if t.is(&["View"]) => (HTML, text()),
            Some(t) if t.is(&["ByteBuffer", "Data"]) => (BYTES, binary()),
            Some(t) => (JSON, s.sink.schema(t, s.l.file)),
            None => (JSON, s.schema(x)),
        };
        let plain = schema == text();
        s.set_mime(if plain && mime == JSON { TEXT } else { mime });
        s.set_schema(schema);
        s.send();
    }
}

impl Body for SwiftBody {
    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        match &x.e {
            E::Call(..) => {
                if !self.asks(s, x) {
                    self.answers(s, x);
                }
            }
            E::Index(base, args) => self.index(s, base, args),
            // `let name: String = try req.content.get(at: "name")`
            E::Let(_, Some(ty), Some(v)) => self.told(s, ty, v),
            E::Dot(Some(base), name, _) => self.member(s, base, name),
            E::Assign(to, v) => match &to.e {
                E::Dot(Some(_), name, _) if matches!(&**name, "status" | "statusCode") => {
                    let codes = s.statuses(v);
                    s.set_status(&codes);
                }
                E::Dot(Some(base), name, _)
                    if &**name == "contentType" && last_of(base) == "headers" =>
                {
                    if let Some(mime) = mime_of(s, v) {
                        s.set_mime(&mime);
                    }
                }
                E::Dot(Some(base), name, _) if &**name == "body" && outgoing(base) => {
                    let mime = s.drafts.first().and_then(|d| d.mime.clone());
                    if let Some(schema) = self.content(s, v, mime.as_deref()) {
                        s.set_schema(schema);
                    }
                }
                E::Index(base, args) if last_of(base) == "headers" => {
                    let key = args.first().and_then(|a| header_name(s, &a.v));
                    if key.is_some_and(|k| k.eq_ignore_ascii_case("content-type")) {
                        if let Some(mime) = mime_of(s, v) {
                            s.set_mime(&mime);
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn give(&self, s: &mut Scan<'_, '_>, x: &X) {
        if matches!(s.fw, "vapor" | "hummingbird" | "generic") {
            if matches!(&x.e, E::Other(_) | E::Let(..) | E::Assign(..) | E::Null) {
                return;
            }
            self.value(s, x, 0);
        }
    }

    fn passes(&self, f: &Func) -> bool {
        f.params.iter().any(|p| p.ty.find(CARRIERS).is_some())
            || f.ret
                .as_ref()
                .is_some_and(|t| t.find(&["Response", "HBResponse"]).is_some())
    }

    fn leaf(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        const KEYED: &[&str] = &[
            "query",
            "queryParameters",
            "queryParams",
            "parameters",
            "urlVariables",
            "cookies",
            "headers",
            "asURLEncoded",
        ];
        match &x.e {
            E::Index(base, args) if type_in(args).is_none() => {
                if KEYED.contains(&last_of(base).as_str()) {
                    return Some(text());
                }
                self.body_of(s, &s.origin(base)).map(held)
            }
            E::Dot(Some(base), name, _) => {
                let held = matches!(&base.e, E::Index(on, _) if last_of(on) == "cookies");
                let verb = last_of(base) == "method" && matches!(&**name, "rawValue" | "string");
                (verb || (held && &**name == "string")).then(text)
            }
            E::Call(..) => {
                let (on, name, _, args) = called(x)?;
                match (last_of(on?).as_str(), name) {
                    ("parameters", "get" | "require") if type_in(args).is_none() => Some(text()),
                    ("parameters", "getCatchall") => {
                        Some(json!({"type": "array", "items": text()}))
                    }
                    ("headers", "first") | (_, "joined") => Some(text()),
                    (who, "param" | "header") if who.starts_with("req") => Some(text()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn body_of(&self, s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        match last_of(x).as_str() {
            "asJSON" => Some(JSON),
            "asURLEncoded" => Some(FORM),
            // `JSONSerialization.jsonObject(with: body)`, `body.jsonDecode()`
            "jsonObject" | "jsonDecode" => {
                let mut found = false;
                crate::langs::tokens::syn::walk(x, &mut |x| {
                    found |= last_of(&s.origin(x)).to_ascii_lowercase().contains("body");
                });
                found.then_some(JSON)
            }
            _ => None,
        }
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, head: Option<&X>, pat: &Toks) -> Vec<String> {
        let about =
            head.is_some_and(|h| last_of(h) == "method") || pat.iter().any(|t| t.is("method"));
        if !about || pat.iter().any(|t| t.is("!=") || t.is("&&")) {
            return Vec::new();
        }
        pat.iter()
            .filter(|t| matches!(t.k, K::Id | K::Str))
            .filter_map(|t| method_name(&t.s))
            .collect()
    }
}
