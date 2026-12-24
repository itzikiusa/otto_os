//! What the bodies of Zig handlers take and answer.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::{json, Value};

use super::schema::written;
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::{Tok, K};
use crate::langs::tokens::out::{
    binary, status_code, text, Login, Sink, BYTES, FORM, HTML, JSON, MULTIPART, TEXT,
};
use crate::langs::tokens::scan::{called, Body, Scan};
use crate::langs::tokens::syn::{walk, walk_all, Arg, Func, Toks, Ty, E, X};
use crate::model::{self, Place, Request, Scheme};

const CARRIERS: &[&str] = &["Request", "Response", "Context", "View", "StaticRequest"];

pub(super) struct ZigBody {
    /// Whether the handler reads a form, so what it asks for by name is in it.
    pub form: bool,
    /// The formats a view of Jetzig answers in.
    pub formats: Vec<String>,
    /// Whether the type a handler gives back says what it answers.
    pub typed: bool,
    /// Whether the handler was seen to answer itself.
    pub sent: Cell<bool>,
    /// What the handler gives back.
    pub gives: Ty,
    /// Whether it runs before a view, so nothing was put together yet.
    pub before: bool,
    /// Whether the view has a template, without which there is no page.
    pub page: bool,
}

/// Whether a word stands anywhere in the code.
pub(super) fn has(toks: &[Tok], word: &str) -> bool {
    toks.iter().any(|t| t.is(word) || has(t.kids(), word))
}

fn last_of(x: &X) -> String {
    match &x.e {
        E::Dot(_, name, _) => name.to_string(),
        E::Name(parts, _) => parts.last().map(ToString::to_string).unwrap_or_default(),
        E::Call(f, _) => last_of(f),
        E::Bin(_, a, _) => last_of(a),
        _ => String::new(),
    }
}

/// Whether an expression starts at the response.
fn outgoing(x: &X) -> bool {
    match &x.e {
        E::Name(parts, _) => matches!(&*parts[0], "res" | "response" | "resp" | "rsp"),
        E::Dot(Some(b), name, _) => matches!(&**name, "res" | "response") || outgoing(b),
        E::Call(b, _) | E::Index(b, _) => outgoing(b),
        _ => false,
    }
}

fn mime_of(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    if let Some(t) = s.text(x) {
        let short = t
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return short.contains('/').then_some(short);
    }
    let known = match last_of(x).to_ascii_uppercase().as_str() {
        "JSON" => JSON,
        "HTML" => HTML,
        "TEXT" => TEXT,
        "XML" => "application/xml",
        "XHTML" => "application/xhtml+xml",
        "CSS" => "text/css",
        "CSV" => "text/csv",
        "JS" => "text/javascript",
        "PDF" => "application/pdf",
        "PNG" => "image/png",
        "JPG" => "image/jpeg",
        "GIF" => "image/gif",
        "SVG" => "image/svg+xml",
        "WEBP" => "image/webp",
        "ICO" => "image/x-icon",
        "WASM" => "application/wasm",
        "EVENTS" => "text/event-stream",
        "BINARY" => BYTES,
        "FORM" => FORM,
        _ => return None,
    };
    Some(known.to_owned())
}

/// The call an expression gets its value from, through `orelse`, `catch` and
/// variables: its name, what it is called on and its arguments.
fn source_call(s: &Scan<'_, '_>, x: &X) -> Option<X> {
    let x = s.origin(x);
    match &x.e {
        E::Call(..) => Some(x),
        E::Bin(_, a, _) => source_call(s, a),
        E::Dot(Some(base), name, _) if matches!(&**name, "value" | "items" | "*") => {
            source_call(s, base)
        }
        E::Branch(head, _) => head.as_ref().and_then(|h| source_call(s, h)),
        _ => None,
    }
}

/// The type names JSON is read into, also when the caller handed it over.
fn target(s: &Scan<'_, '_>, args: &[Arg]) -> Option<Ty> {
    let at = &args.first()?.v;
    if let E::Name(parts, _) = &at.e {
        if let [name] = &parts[..] {
            if let Some((Some(ty), Some(v))) = s.l.vars.get(name) {
                if ty.is(&["type"]) {
                    return written(v);
                }
            }
        }
    }
    written(at)
}

/// The type a word of Jetzig stands for: `getT(.integer, "page")`.
fn worded(args: &[Arg]) -> Option<Value> {
    let kind = match last_of(&args.first()?.v).as_str() {
        "integer" | "int" => "integer",
        "float" => "number",
        "boolean" => "boolean",
        "string" => "string",
        _ => return None,
    };
    Some(json!({"type": kind}))
}

/// Whether a field of a form is a file: its name is asked for, or its content is
/// only measured.
fn uploaded(s: &Scan<'_, '_>, call: &X) -> bool {
    let from = |x: &X| source_call(s, x).is_some_and(|c| Rc::ptr_eq(&c, call));
    let mut named = false;
    let (mut used, mut measured) = (0, 0);
    walk_all(&s.code(), &mut |x| {
        let E::Dot(Some(on), name, _) = &x.e else {
            return;
        };
        match &**name {
            "filename" => named |= from(on),
            "value" if from(on) => used += 1,
            "len" => {
                if let E::Dot(Some(inner), what, _) = &on.e {
                    measured += usize::from(&**what == "value" && from(inner));
                }
            }
            _ => {}
        }
    });
    named || (used > 0 && used == measured)
}

/// What Jetzig answers when a view is not reached.
fn refused() -> Value {
    let of = json!({"type": "object", "properties": {"message": {"type": "string"}, "code": {"type": "string"}},
        "required": ["message", "code"]});
    json!({"type": "object", "properties": {"status": of}, "required": ["status"]})
}

/// Media type and schema of a value Tokamak is given to answer with.
pub(super) fn shown(sink: &mut Sink<'_>, ty: &Ty, file: u32) -> Option<(&'static str, Value)> {
    Some(match ty.name.as_str() {
        "void" | "" | "anytype" | "Status" => return None,
        "string" => (TEXT, text()),
        "EventStream" => ("text/event-stream", text()),
        _ => (JSON, sink.schema(ty, file)),
    })
}

impl ZigBody {
    fn named(&self, s: &mut Scan<'_, '_>, name: &str, ty: Option<&Ty>) {
        let sends = s
            .methods
            .iter()
            .any(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH"));
        if s.fw == "jetzig" {
            if !sends {
                s.param(Place::Query, name, ty, false);
                return;
            }
            for mime in [FORM, JSON] {
                let schema = ty.map_or_else(text, |t| s.sink.schema(t, s.l.file));
                s.field(mime, name, schema);
            }
        } else if self.form && sends {
            let schema = ty.map_or_else(text, |t| s.sink.schema(t, s.l.file));
            s.field(FORM, name, schema);
        } else {
            s.param(Place::Query, name, ty, false);
        }
    }

    /// `x.get("name")`, by what `x` was made from.
    fn get(&self, s: &mut Scan<'_, '_>, x: &X, on: &X, args: &[Arg], ty: Option<&Ty>) -> bool {
        let Some(key) = args.last().and_then(|a| s.text(&a.v)) else {
            return false;
        };
        let from = source_call(s, on);
        let made = from.as_ref().map(last_of).unwrap_or_default();
        match made.as_str() {
            "query" | "queryParams" => s.param(Place::Query, &key, ty, false),
            "cookies" => s.param(Place::Cookie, &key, ty, false),
            "formData" => {
                let schema = ty.map_or_else(text, |t| s.sink.schema(t, s.l.file));
                s.field(FORM, &key, schema);
            }
            "multiFormData" => {
                let of = if uploaded(s, x) { binary() } else { text() };
                s.field(MULTIPART, &key, of);
            }
            "jsonObject" | "jsonValue" => {
                let schema = ty.map_or_else(model::unknown_schema, |t| s.sink.schema(t, s.l.file));
                s.field(JSON, &key, schema);
            }
            "params" => self.named(s, &key, ty),
            _ if last_of(on) == "headers" && !outgoing(on) => {
                s.param(Place::Header, &key, None, false);
            }
            _ => return false,
        }
        true
    }

    /// Gives whether a call read something of the request.
    fn asks(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, _, args)) = called(x) else {
            return false;
        };
        match (on, name) {
            (Some(on), "param") if !outgoing(on) => {
                if let Some(name) = args.first().and_then(|a| s.text(&a.v)) {
                    s.param(Place::Path, &name, None, true);
                }
            }
            (Some(on), "getT") => {
                let kind = worded(args).and_then(|of| of["type"].as_str().map(str::to_owned));
                let ty = kind.and_then(|k| match k.as_str() {
                    "integer" => Some(Ty::new("i64", Vec::new())),
                    "number" => Some(Ty::new("f64", Vec::new())),
                    "boolean" => Some(Ty::new("bool", Vec::new())),
                    _ => None,
                });
                return self.get(s, x, on, args, ty.as_ref());
            }
            (Some(on), "get") => return self.get(s, x, on, args, None),
            (Some(on), "header" | "getHeader") if args.len() == 1 && !outgoing(on) => {
                if let Some(name) = s.text(&args[0].v) {
                    s.param(Place::Header, &name, None, false);
                }
            }
            (Some(_), "getHeaderCommon") => {
                if args.first().is_some_and(|a| last_of(&a.v) == "auth") {
                    s.param(Place::Header, "authorization", None, false);
                }
            }
            (Some(_), "getParamStr" | "getParamSlice") => {
                if let Some(name) = args.last().and_then(|a| s.text(&a.v)) {
                    self.named(s, &name, None);
                }
            }
            (Some(_), "getCookieStr" | "getCookie") => {
                if let Some(name) = args.iter().rev().find_map(|a| s.text(&a.v)) {
                    s.param(Place::Cookie, &name, None, false);
                }
            }
            // The number behind a parameter.
            (Some(_), "parseInt" | "parseUnsigned" | "parseFloat") if args.len() > 1 => {
                let ty = target(s, args);
                let from = source_call(s, &args[1].v);
                let Some((Some(on), what, _, inner)) = from.as_ref().and_then(called) else {
                    return false;
                };
                let key = inner.last().and_then(|a| s.text(&a.v));
                match (what, key) {
                    ("param", Some(name)) => s.param(Place::Path, &name, ty.as_ref(), true),
                    ("get", Some(_)) => {
                        let (from, on) =
                            (from.clone().unwrap_or_else(|| Rc::clone(x)), Rc::clone(on));
                        let inner = inner.to_vec();
                        return self.get(s, &from, &on, &inner, ty.as_ref());
                    }
                    ("getParamSlice" | "getParamStr", Some(name)) => {
                        self.named(s, &name, ty.as_ref());
                    }
                    _ => return false,
                }
            }
            (Some(on), "json") if args.len() == 1 && !outgoing(on) => {
                let schema = match target(s, args) {
                    Some(ty) => s.sink.schema(&ty, s.l.file),
                    None => model::unknown_schema(),
                };
                s.take(JSON, schema);
            }
            (Some(_), "readJson") => {
                if let Some(ty) = target(s, args) {
                    let schema = s.sink.schema(&ty, s.l.file);
                    s.take(JSON, schema);
                }
            }
            (Some(_), "readQuery") => self.query(s, args),
            (Some(_), "jsonObject" | "jsonValue") => s.take(JSON, model::unknown_schema()),
            (Some(_), "formData") => s.take(FORM, model::unknown_schema()),
            (Some(_), "multiFormData") => s.take(MULTIPART, model::unknown_schema()),
            (Some(_), "expectParams") => {
                let sends = s
                    .methods
                    .iter()
                    .any(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH"));
                if !sends {
                    self.query(s, args);
                } else if let Some(ty) = target(s, args) {
                    for mime in [FORM, JSON] {
                        let schema = s.sink.schema(&ty, s.l.file);
                        s.take(mime, schema);
                    }
                }
            }
            (Some(on), "file") if s.fw == "jetzig" && last_of(on) == "request" => {
                if let Some(name) = args.first().and_then(|a| s.text(&a.v)) {
                    s.field(MULTIPART, &name, binary());
                }
            }
            (_, "parseFromSlice" | "parseFromSliceLeaky") if args.len() > 2 => {
                if !self.body_text(s, &args[2].v) {
                    return false;
                }
                let schema = match target(s, args) {
                    Some(ty) => s.sink.schema(&ty, s.l.file),
                    None => model::unknown_schema(),
                };
                s.take(JSON, schema);
            }
            (Some(on), "body") if args.is_empty() && !outgoing(on) => raw(s),
            _ => return false,
        }
        true
    }

    fn query(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let Some(ty) = target(s, args) else { return };
        let all = s.sink.params_of(&ty, Place::Query, s.l.file);
        for p in all.unwrap_or_default() {
            s.param_as(p.place, &p.name, p.schema, p.required);
        }
    }

    /// Whether a text is the body of the request.
    fn body_text(&self, s: &Scan<'_, '_>, x: &X) -> bool {
        let x = s.origin(x);
        let mut found = false;
        walk(&x, &mut |x| {
            if let E::Dot(Some(on), name, _) = &x.e {
                found |= &**name == "body" && !outgoing(on);
            }
            // `if (r.body) |body| { .. }`
            if let E::Name(parts, _) = &x.e {
                found |= matches!(&*parts[0], "body" | "payload");
            }
        });
        found
    }

    // ----- the response -----

    /// The schema of JSON that was written into a text.
    fn json(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        let from = source_call(s, x)?;
        let (_, name, _, args) = called(&from)?;
        let at = match name {
            "stringifyAlloc" | "valueAlloc" | "stringifyBuf" | "stringify" | "allocPrintJson" => 1,
            "toJson" => return Some(model::unknown_schema()),
            // `std.fmt.allocPrint(a, "{f}", .{std.json.fmt(value, .{})})`
            "allocPrint" | "bufPrint" | "bufPrintZ" => {
                let mut value = None;
                walk(&from, &mut |x| {
                    if let Some((Some(on), "fmt", _, args)) = called(x) {
                        if last_of(on) == "json" {
                            value = args.first().map(|a| Rc::clone(&a.v));
                        }
                    }
                });
                return value.map(|v| s.schema(&v));
            }
            _ => return None,
        };
        args.get(at).map(|a| s.schema(&a.v))
    }

    fn put(&self, s: &mut Scan<'_, '_>, x: &X, usual: Option<&str>) {
        self.sent.set(true);
        if let Some(schema) = self.json(s, x) {
            s.set_mime(JSON);
            s.set_schema(schema);
            return;
        }
        let written = s.text(x);
        let known = written.as_deref().map(str::trim_start);
        let set = s.drafts.first().is_some_and(|d| d.mime.is_some());
        let schema = s.schema(x);
        match (known, usual) {
            _ if set => {}
            (Some(t), _) if t.starts_with(['{', '[']) && schema != text() => s.set_mime(JSON),
            (Some(t), _) if t.starts_with('<') => s.set_mime(HTML),
            (_, Some(usual)) => s.set_mime(usual),
            _ => {}
        }
        s.set_schema(if model::is_unknown_schema(&schema) {
            text()
        } else {
            schema
        });
    }

    fn answers(&self, s: &mut Scan<'_, '_>, x: &X) {
        let Some((Some(on), name, _, args)) = called(x) else {
            return;
        };
        let first = args.first().map(|a| &a.v);
        let status =
            |s: &Scan<'_, '_>, i: usize| args.get(i).map(|a| s.statuses(&a.v)).unwrap_or_default();
        match name {
            "json" if args.len() > 1 || outgoing(on) => {
                self.sent.set(true);
                let schema = first.map(|x| s.schema(x));
                s.set_mime(JSON);
                s.set_schema(schema.unwrap_or_else(model::unknown_schema));
            }
            "sendJson" => {
                self.sent.set(true);
                let schema = first.map(|x| self.json(s, x).unwrap_or_else(|| s.schema(x)));
                s.set_mime(JSON);
                let schema = schema.filter(|v| *v != text());
                s.set_schema(schema.unwrap_or_else(model::unknown_schema));
                s.send();
            }
            "sendBody" => {
                if let Some(x) = first {
                    self.put(s, x, Some(HTML));
                }
                s.send();
            }
            "sendFile" => {
                self.sent.set(true);
                s.fresh(&[], Some(BYTES), Some(binary()));
                s.send();
            }
            "sendError" => {
                self.sent.set(true);
                for code in status(s, 2) {
                    s.answer(code, Some(HTML), Some(text()));
                }
            }
            "setStatus" | "setStatusNumeric" => {
                self.sent.set(true);
                let codes = status(s, 0);
                s.set_status(&codes);
            }
            "setContentType" => {
                if let Some(mime) = first.and_then(|x| mime_of(s, x)) {
                    s.set_mime(&mime);
                }
            }
            "setHeader" | "header" if args.len() == 2 => {
                let about = s.text(&args[0].v).unwrap_or_default();
                if about.eq_ignore_ascii_case("content-type") {
                    if let Some(mime) = mime_of(s, &args[1].v) {
                        s.set_mime(&mime);
                    }
                }
            }
            "redirectTo" | "redirect" => {
                self.sent.set(true);
                let mut codes = status(s, 1);
                if let Some(E::Make(_, fields)) = args.get(1).map(|a| &a.v.e) {
                    codes = fields.iter().flat_map(|(_, x)| s.statuses(x)).collect();
                }
                if codes.is_empty() {
                    codes.push(302);
                }
                for code in codes {
                    if s.fw != "jetzig" {
                        s.answer(code, None, None);
                        continue;
                    }
                    // It says where to go in the format that was asked for.
                    let mut to = refused();
                    to["properties"]["location"] = text();
                    to["required"] = json!(["location", "status"]);
                    s.answer(code, Some(HTML), Some(text()));
                    s.answer(code, Some(JSON), Some(to));
                }
                self.done(s);
            }
            "chunk" => {
                if let Some(x) = first {
                    self.put(s, x, None);
                }
            }
            "writer" if outgoing(on) => {
                self.sent.set(true);
                if s.drafts.iter().all(|d| d.schema.is_none()) {
                    s.set_schema(text());
                }
            }
            "startEventStream" | "startEventStreamSync" => {
                self.sent.set(true);
                s.set_mime("text/event-stream");
                s.set_schema(text());
            }
            "upgradeWebsocket" | "upgrade" => {
                self.sent.set(true);
                s.answer(101, None, None);
                self.done(s);
            }
            "send" if s.fw == "tokamak" => {
                if let Some(x) = first {
                    self.returned(s, x);
                }
            }
            _ if s.fw == "jetzig" => self.view(s, name, args, x.line),
            _ => {}
        }
    }

    /// Nothing more is answered on this way.
    fn done(&self, s: &mut Scan<'_, '_>) {
        for d in &mut s.drafts {
            d.sent = true;
        }
    }

    /// What Jetzig's requests answer with.
    fn view(&self, s: &mut Scan<'_, '_>, name: &str, args: &[Arg], line: u32) {
        let last = args.last().map(|a| s.statuses(&a.v)).unwrap_or_default();
        let last = if last.is_empty() { vec![200] } else { last };
        match name {
            "render" | "renderTemplate" | "fail" => {
                let mut roots: Vec<Rc<str>> = Vec::new();
                for (var, (_, v)) in &s.l.vars {
                    let made = v.as_ref().and_then(|v| called(v).map(|c| c.1.to_owned()));
                    let so_far = v.as_ref().is_some_and(|v| v.line <= line);
                    if so_far && matches!(made.as_deref(), Some("root" | "object" | "data")) {
                        roots.push(Rc::clone(var));
                    }
                }
                roots.sort();
                let data = roots.iter().find_map(|r| s.written(r));
                let all: &[String] = &self.formats;
                let failed = name == "fail";
                let page = failed || self.page || name == "renderTemplate";
                let takes = |f: &str| failed || all.is_empty() || all.iter().any(|x| x == f);
                for code in last {
                    if page && takes("html") {
                        s.answer(code, Some(HTML), Some(text()));
                    }
                    if takes("json") {
                        let none = if self.before {
                            refused()
                        } else {
                            json!({"type": "object"})
                        };
                        let schema = data.clone().unwrap_or(none);
                        s.answer(code, Some(JSON), Some(schema));
                    }
                }
                self.done(s);
            }
            "renderText" | "renderContent" => {
                for code in last {
                    s.answer(code, Some(TEXT), Some(text()));
                }
                self.done(s);
            }
            "getUserId" => s.out.logins.push(Login::Unclear),
            _ => {}
        }
    }

    /// What a handler of Tokamak returns, when it says more than its type.
    fn returned(&self, s: &mut Scan<'_, '_>, x: &X) {
        let x = s.origin(x);
        match &x.e {
            E::Dot(Some(base), name, _) if last_of(base) == "error" => {
                let code = match &**name {
                    "BadRequest" => 400,
                    "Unauthorized" => 401,
                    "Forbidden" => 403,
                    "NotFound" => 404,
                    _ => 500,
                };
                let schema = json!({"type": "object", "properties": {"error": {"type": "string"}},
                    "required": ["error"]});
                s.answer(code, Some(JSON), Some(schema));
            }
            // `return find(id) orelse error.NotFound;`
            E::Bin(op, _, b) if matches!(&**op, "orelse" | "catch") => {
                self.returned(s, b);
                self.typed_value(s);
                return;
            }
            E::Make(None, _) | E::List(_) if !self.typed => {
                self.sent.set(true);
                let schema = s.schema(&x);
                s.set_mime(JSON);
                s.set_schema(schema);
                return;
            }
            // Which answers follow is up to the arms.
            E::Branch(..) => return,
            _ if self.gives.is(&["Status"]) => {
                let codes = s.statuses(&x);
                self.sent.set(self.sent.get() || !codes.is_empty());
                s.set_status(&codes);
                return;
            }
            _ => {
                if self.typed {
                    self.typed_value(s);
                    return;
                }
            }
        }
        self.done(s);
    }

    /// A value of the declared type is answered, with the status set before.
    fn typed_value(&self, s: &mut Scan<'_, '_>) {
        if let Some((mime, schema)) = shown(s.sink, &self.gives, s.l.file) {
            self.sent.set(true);
            for d in &mut s.drafts {
                d.sent = false;
            }
            if s.drafts.iter().all(|d| d.mime.is_none()) {
                s.set_mime(mime);
            }
            s.set_schema(schema);
        }
    }
}

/// The body is used as it came.
fn raw(s: &mut Scan<'_, '_>) {
    if matches!(s.out.request, Request::None) {
        s.out.request = Request::Unknown;
    }
}

impl Body for ZigBody {
    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        match &x.e {
            E::Call(..) => {
                if !self.asks(s, x) {
                    self.answers(s, x);
                }
            }
            E::Dot(Some(base), name, _)
                if &**name == "body" && s.fw == "zap" && !outgoing(base) =>
            {
                raw(s);
            }
            E::Assign(to, v) => {
                let E::Dot(Some(base), name, _) = &to.e else {
                    return;
                };
                if !outgoing(base) {
                    return;
                }
                match &**name {
                    "status" => {
                        self.sent.set(true);
                        let codes = match &v.e {
                            E::Call(_, args) if args.len() == 1 => s.statuses(&args[0].v),
                            _ => s.statuses(v),
                        };
                        s.set_status(&codes);
                    }
                    "body" => self.put(s, v, None),
                    "content_type" => {
                        if let Some(mime) = mime_of(s, v) {
                            s.set_mime(&mime);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn give(&self, s: &mut Scan<'_, '_>, x: &X) {
        if s.fw == "tokamak" {
            self.returned(s, x);
        }
    }

    fn leaf(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        if let E::Dot(Some(_), name, _) = &x.e {
            return (&**name == "len").then(|| json!({"type": "integer"}));
        }
        let (on, name, _, args) = called(x)?;
        let made = source_call(s, on?)
            .as_ref()
            .map(last_of)
            .unwrap_or_default();
        let asked = [
            "query",
            "queryParams",
            "formData",
            "multiFormData",
            "cookies",
            "params",
        ]
        .contains(&&*made);
        match name {
            "getT" if asked => worded(args),
            "get" if asked && made != "params" => Some(text()),
            _ => None,
        }
    }

    fn value(&self, s: &mut Scan<'_, '_>, x: &X) -> Value {
        // `var lamps = try root.put("lamps", .array);` is filled later on.
        if let ("jetzig", E::Dot(None, kind, _)) = (s.fw, &x.e) {
            if matches!(&**kind, "array" | "object") {
                let is_it = |v: &X| {
                    called(v).is_some_and(|c| c.3.last().is_some_and(|a| Rc::ptr_eq(&a.v, x)))
                };
                let var =
                    s.l.vars
                        .iter()
                        .find(|(_, (_, v))| v.as_ref().is_some_and(is_it));
                let var = var.map(|(name, _)| Rc::clone(name));
                return var
                    .and_then(|v| s.written(&v))
                    .unwrap_or_else(|| match &**kind {
                        "array" => json!({"type": "array", "items": {}}),
                        _ => json!({"type": "object"}),
                    });
            }
        }
        s.schema(x)
    }

    fn passes(&self, f: &Func) -> bool {
        f.params.iter().any(|p| p.ty.find(CARRIERS).is_some())
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, head: Option<&X>, pat: &Toks) -> Vec<String> {
        let on = |x: &X| matches!(last_of(x).as_str(), "method" | "methodAsEnum");
        if !(head.is_some_and(on) || pat.iter().any(|t| t.is("method")))
            || pat.iter().any(|t| t.is("!="))
        {
            return Vec::new();
        }
        pat.iter()
            .filter(|t| t.k == K::Id)
            .filter_map(|t| method_name(&t.s))
            .collect()
    }
}

/// The scheme one of Zap's own checks asks for.
pub(super) fn zap_scheme(name: &str) -> Option<Login> {
    Some(match name.strip_prefix("zap.")? {
        "bearer" => Login::Needs(vec![Scheme::Bearer]),
        "basic" => Login::Needs(vec![Scheme::Basic]),
        "session" => Login::Unclear,
        _ => return None,
    })
}

/// A status written as `.not_found` or a number, for routes that only send it.
pub(super) fn ready(value: Option<&str>) -> Option<i64> {
    let value = value?;
    value.parse().ok().or_else(|| status_code(value))
}
