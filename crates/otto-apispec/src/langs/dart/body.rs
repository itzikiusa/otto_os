//! What the bodies of Dart handlers take and answer.

use serde_json::{json, Value};

use super::frog::on_method;
use super::schema::LATER;
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::{Tok, K};
use crate::langs::tokens::out::{
    binary, file_reply, placeholders, status_code, text, Login, BYTES, FORM, HTML, JSON, MULTIPART,
    TEXT,
};
use crate::langs::tokens::scan::{called, literal_json, Body, Scan, BODY};
use crate::langs::tokens::syn::{walk, walk_all, Arg, Func, Toks, Ty, E, X};
use crate::model::{self, Op, Param, Place, Scheme};

const CARRIERS: &[&str] = &[
    "Request",
    "RequestContext",
    "ResponseContext",
    "HttpRequest",
    "HttpResponse",
    "Response",
    "Session",
];

pub(super) struct DartBody {
    /// Parameters of the path in order.
    pub names: Vec<String>,
    /// What the path itself says about their types.
    pub types: Vec<Param>,
    /// Variables that are checked to be an uploaded file.
    pub files: Vec<String>,
    /// Whether the handler looks at uploaded files.
    pub uploads: bool,
}

/// Classes of an uploaded file.
const UPLOADS: &[&str] = &["HttpBodyFileUpload", "UploadedFile"];

impl DartBody {
    pub fn new(op: &Op, f: &Func) -> Self {
        let mut files = Vec::new();
        checked(&f.src, &mut files);
        let mut uploads = !files.is_empty();
        walk_all(&f.body(), &mut |x| {
            uploads |= matches!(&x.e, E::Dot(Some(_), name, _) if &**name == "uploadedFiles");
        });
        Self {
            names: placeholders(&op.path),
            types: op
                .params
                .iter()
                .filter(|p| p.place == Place::Path)
                .cloned()
                .collect(),
            files,
            uploads,
        }
    }

    /// The schema of a parameter of the path.
    fn of_path(&self, name: &str) -> Option<Value> {
        let known = self.types.iter().find(|p| p.name == name);
        let known = known.map(|p| p.schema.clone());
        known.or_else(|| self.names.iter().any(|n| n == name).then(text))
    }

    /// Whether an expression is a file somebody sent.
    fn upload(&self, s: &Scan<'_, '_>, x: &X) -> bool {
        let named =
            matches!(&x.e, E::Name(p, _) if p.len() == 1 && self.files.iter().any(|f| *f == *p[0]));
        let from = s.origin(x);
        let taken = match &from.e {
            E::Index(base, _) => last_of(&s.origin(base)) == "files",
            E::Dot(Some(base), ..) => last_of(base) == "uploadedFiles",
            E::Call(..) => called(&from)
                .and_then(|c| c.0)
                .is_some_and(|on| last_of(on) == "uploadedFiles"),
            _ => false,
        };
        named || taken || s.ty(x).is_some_and(|t| t.find(UPLOADS).is_some())
    }

    /// The kind of body a value is taken from.
    fn within(&self, s: &Scan<'_, '_>, x: &X, depth: u32) -> Option<&'static str> {
        let x = s.origin(x);
        if depth > 12 {
            return None;
        }
        if let Some(mime) = self.body_of(s, &x) {
            return Some(mime);
        }
        match &x.e {
            E::Index(base, _) | E::As(base, _) => self.within(s, base, depth + 1),
            _ => None,
        }
    }
}

/// `photo is! UploadedFile`, `photo is UploadedFile`, `photo as UploadedFile`
fn checked(toks: &[Tok], out: &mut Vec<String>) {
    for (i, t) in toks.iter().enumerate() {
        if UPLOADS.iter().any(|u| t.is(u)) {
            let mut before = toks[..i].iter().rev().skip_while(|t| t.is("!"));
            let asked = before
                .next()
                .is_some_and(|t| t.is("is") || t.is("as") || t.is("is!"));
            if let (true, Some(name)) = (asked, before.next().and_then(Tok::id)) {
                out.push(name.to_owned());
            }
        }
        checked(t.kids(), out);
    }
}

fn last_of(x: &X) -> String {
    match &x.e {
        E::Dot(_, name, _) => name.to_string(),
        E::Name(parts, _) => parts.last().map(ToString::to_string).unwrap_or_default(),
        E::Call(f, _) => last_of(f),
        E::As(x, _) | E::Not(x) | E::Cascade(x, _) => last_of(x),
        _ => String::new(),
    }
}

/// Whether an expression starts at the response.
fn outgoing(x: &X) -> bool {
    match &x.e {
        E::Name(parts, _) => parts[0].to_ascii_lowercase().starts_with("res"),
        E::Dot(Some(b), name, _) => &**name == "response" || outgoing(b),
        E::Call(b, _) | E::Index(b, _) | E::As(b, _) | E::Cascade(b, _) => outgoing(b),
        _ => false,
    }
}

/// The name inside `File('public/x.pdf')`.
fn file_name(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    let x = s.origin(x);
    s.text(&x).or_else(|| match called(&x) {
        Some((_, "File" | "file", _, args)) => args.first().and_then(|a| s.text(&a.v)),
        _ => None,
    })
}

fn label<'a>(args: &'a [Arg], name: &str) -> Option<&'a X> {
    args.iter()
        .find(|a| a.label.as_deref() == Some(name))
        .map(|a| &a.v)
}

fn plain(args: &[Arg], n: usize) -> Option<&X> {
    args.iter()
        .filter(|a| a.label.is_none())
        .nth(n)
        .map(|a| &a.v)
}

fn mime_of(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    let x = s.origin(x);
    if let Some(t) = s.text(&x) {
        let short = t
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return short.contains('/').then_some(short);
    }
    // `ContentType('application', 'json')`, `MediaType('text', 'html')`
    if let E::Call(_, args) = &x.e {
        let two = (plain(args, 0), plain(args, 1));
        if let (Some(a), Some(b)) = two {
            if let (Some(a), Some(b)) = (s.text(a), s.text(b)) {
                return Some(format!("{a}/{b}").to_ascii_lowercase());
            }
        }
        return args.first().and_then(|a| mime_of(s, &a.v));
    }
    let known = match last_of(&x).as_str() {
        "json" => JSON,
        "html" => HTML,
        "text" | "plainText" => TEXT,
        "binary" | "octetStream" => BYTES,
        "xml" => "application/xml",
        "css" => "text/css",
        "csv" => "text/csv",
        "javascript" => "text/javascript",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpeg" => "image/jpeg",
        "formUrlEncoded" => FORM,
        "multipartFormData" => MULTIPART,
        _ => return None,
    };
    Some(known.to_owned())
}

/// The name of a header: text or `HttpHeaders.contentTypeHeader`.
fn header_name(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    if let Some(t) = s.text(x) {
        return Some(t);
    }
    let E::Dot(Some(_), name, _) = &x.e else {
        return None;
    };
    let short = name.strip_suffix("Header").unwrap_or(name);
    let mut out = String::new();
    for c in short.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    Some(out)
}

impl DartBody {
    // ----- the request -----

    /// `x['name']` with the type it is turned into.
    fn index(&self, s: &mut Scan<'_, '_>, base: &X, args: &[Arg], ty: Option<&Ty>) {
        let Some(key) = args.first().map(|a| &a.v) else {
            return;
        };
        let from = s.origin(base);
        let who = last_of(&from);
        if who == "headers" {
            if let (Some(k), false) = (header_name(s, key), outgoing(&from)) {
                s.param(Place::Header, &k, ty, false);
            }
            return;
        }
        // `pathParameters.raw[#id]`
        let symbol = match &key.e {
            E::Name(parts, _) if who == "raw" => parts.last().map(ToString::to_string),
            _ => None,
        };
        let Some(k) = s.text(key).or(symbol) else {
            return;
        };
        let inner = match &from.e {
            E::Dot(Some(b), _, _) => last_of(b),
            _ => String::new(),
        };
        let within = |names: &[&str]| {
            names.contains(&who.as_str()) || (who == "raw" && names.contains(&inner.as_str()))
        };
        if within(&["queryParameters", "queryParametersAll", "query"]) {
            s.param(Place::Query, &k, ty, false);
        } else if within(&["params", "variables", "pathParameters"]) {
            if s.fw == "angel3" && !self.names.contains(&k) {
                return;
            }
            s.param(Place::Path, &k, ty, true);
        } else if who == "files" {
            s.field(MULTIPART, &k, binary());
        } else if who == "fields" {
            s.field(MULTIPART, &k, text());
        } else if let Some(mime) = self.body_of(s, &from) {
            let checked = self.files.iter().any(|f| {
                let v = s.l.vars.get(f.as_str()).and_then(|(_, v)| v.as_ref());
                matches!(v.map(|v| &v.e), Some(E::Index(_, a)) if a.first().and_then(|a| s.text(&a.v)).as_ref() == Some(&k))
            });
            let file = checked || ty.is_some_and(|t| t.is(UPLOADS));
            let schema = match ty {
                _ if file => binary(),
                Some(ty) => s.sink.schema(ty, s.l.file),
                None if mime == MULTIPART => text(),
                // Whatever was sent is taken as it is.
                None => json!({}),
            };
            s.field(if file { MULTIPART } else { mime }, &k, schema);
        }
    }

    /// Gives whether a call read something of the request.
    fn asks(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, gens, args)) = called(x) else {
            return false;
        };
        let who = on.map(last_of).unwrap_or_default();
        let first = args.first().map(|a| s.origin(&a.v));
        match (&*who, name) {
            // `int.parse(req.params['id'])`
            ("int" | "double" | "num" | "bool" | "DateTime", "parse" | "tryParse") => {
                if let Some(E::Index(base, key)) = first.as_ref().map(|x| &x.e) {
                    self.index(s, base, key, Some(&Ty::new(&who, Vec::new())));
                }
            }
            // `params(request, 'id')` of shelf_router
            ("", "params") if args.len() == 2 => {
                if let Some(k) = s.text(&args[1].v) {
                    s.param(Place::Path, &k, None, true);
                }
            }
            ("headers", "value" | "getHeaderValue") if !on.is_some_and(outgoing) => {
                if let Some(k) = args.first().and_then(|a| header_name(s, &a.v)) {
                    s.param(Place::Header, &k, None, false);
                }
            }
            // `User.fromJson(body)`
            (class, "fromJson" | "fromMap") => {
                let about = args.first().and_then(|a| self.body_in(s, &a.v));
                if let Some(mime) = about {
                    let schema = s.sink.schema(&Ty::new(class, Vec::new()), s.l.file);
                    s.take_type(mime, schema);
                }
            }
            // `req.deserializeBody(User.fromJson)`
            (_, "deserializeBody" | "decodeBody") => {
                let class = first.and_then(|x| match &x.e {
                    E::Dot(Some(b), ..) => Some(last_of(b)),
                    _ => None,
                });
                let ty = class
                    .map(|c| Ty::new(&c, Vec::new()))
                    .or(gens.first().cloned());
                let schema = match ty {
                    Some(ty) => s.sink.schema(&ty, s.l.file),
                    None => model::unknown_schema(),
                };
                s.take(JSON, schema);
            }
            ("body", "decode" | "as") if s.fw == "conduit" => {
                let ty = gens.first().filter(|t| !t.is(&["Map", "List", "dynamic"]));
                let schema = match ty {
                    Some(ty) => s.sink.schema(ty, s.l.file),
                    None => model::unknown_schema(),
                };
                s.take(JSON, schema);
            }
            (_, "formData") => s.take(MULTIPART, model::unknown_schema()),
            (_, "readAsString" | "read" | "readAsBytes" | "parseBody" | "bytes" | "body")
                if who.starts_with("req") =>
            {
                s.take_raw();
            }
            _ => match self.body_of(s, x) {
                Some(mime) => s.take(mime, model::unknown_schema()),
                None => return false,
            },
        }
        true
    }

    /// The kind of body an argument is, looking through what only changes its
    /// form: `Map<String, dynamic>.from(body)`.
    fn body_in(&self, s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        let x = s.origin(x);
        if let Some(mime) = self.body_of(s, &x) {
            return Some(mime);
        }
        match &x.e {
            E::As(x, _) => self.body_in(s, x),
            E::Call(_, args) => args.iter().find_map(|a| self.body_in(s, &a.v)),
            _ => None,
        }
    }

    // ----- the response -----

    /// The content of an answer: its media type, if it says so, and schema.
    fn content(&self, s: &mut Scan<'_, '_>, x: &X) -> (Option<String>, Value) {
        let x = s.origin(x);
        if let Some((on, name, _, args)) = called(&x) {
            let who = on.map(last_of).unwrap_or_default();
            let first = args.first().map(|a| &a.v);
            match (&*who, name) {
                (_, "jsonEncode") | ("json" | "JSON", "encode") => {
                    let schema = first.map(|x| s.schema(x));
                    return (
                        Some(JSON.to_owned()),
                        schema.unwrap_or_else(model::unknown_schema),
                    );
                }
                ("Body", "fromString" | "fromData" | "fromDataStream") => {
                    let (known, schema) = match first {
                        Some(x) if name == "fromString" => self.content(s, x),
                        _ => (Some(BYTES.to_owned()), binary()),
                    };
                    let told = label(args, "mimeType").and_then(|x| mime_of(s, x));
                    return (told.or(known), schema);
                }
                ("Body", "empty") => return (None, Value::Null),
                _ => {}
            }
        }
        if let Some(schema) = s.text(&x).as_deref().and_then(literal_json) {
            return (Some(JSON.to_owned()), schema);
        }
        (None, s.schema(&x))
    }

    fn answered(&self, s: &mut Scan<'_, '_>, name: &str, args: &[Arg]) {
        let stated = label(args, "statusCode").map(|x| s.statuses(x));
        let number = if name == "Response" {
            plain(args, 0)
        } else {
            None
        };
        let mut status = match name {
            "Response" | "json" | "bytes" | "stream" | "new" => Vec::new(),
            "serverError" => vec![500],
            _ => status_code(name).into_iter().collect(),
        };
        if let Some(all) = stated.or_else(|| number.map(|x| s.statuses(x))) {
            status = all;
        }
        let positional = match (s.fw, name) {
            (_, "Response" | "movedPermanently" | "found" | "seeOther" | "json") => None,
            ("conduit", "created") => None,
            _ => plain(args, 0),
        };
        let given = label(args, "body").or(if s.fw == "conduit" && name == "Response" {
            plain(args, 2)
        } else {
            positional
        });
        let headers = label(args, "headers").or(if s.fw == "conduit" && name == "Response" {
            plain(args, 1)
        } else {
            None
        });
        let told = headers.and_then(|x| self.typed(s, x));
        // These send text as text whatever is in it.
        let plain = matches!(s.fw, "shelf_router" | "dart_frog") && name != "json";
        let (mut mime, mut schema) = (None, None);
        if let Some(x) = given.filter(|x| !matches!(x.e, E::Null)) {
            let (known, value) = self.content(s, x);
            if !value.is_null() {
                let usual = match (s.fw, name) {
                    ("conduit", _) | (_, "json") => JSON,
                    (_, "bytes" | "stream") => BYTES,
                    _ if value == text() || model::is_unknown_schema(&value) => TEXT,
                    _ => JSON,
                };
                let known = known.filter(|_| !plain);
                let wrapped = plain && usual == JSON;
                mime = Some(match known {
                    Some(known) => known,
                    None if wrapped => TEXT.to_owned(),
                    None => usual.to_owned(),
                });
                // JSON that is sent as text keeps its schema.
                schema = Some(if usual == BYTES { binary() } else { value });
            }
        } else if matches!(name, "bytes" | "stream") {
            mime = Some(BYTES.to_owned());
            schema = Some(binary());
        }
        let mime = told.or(mime);
        s.fresh(&status, mime.as_deref(), schema);
    }

    /// The media type a map of headers sets.
    fn typed(&self, s: &Scan<'_, '_>, x: &X) -> Option<String> {
        let x = s.origin(x);
        let E::Map(pairs) = &x.e else { return None };
        pairs
            .iter()
            .find(|(k, _)| {
                header_name(s, k).is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
            })
            .and_then(|(_, v)| mime_of(s, v))
    }

    fn answers(&self, s: &mut Scan<'_, '_>, x: &X) {
        let Some((on, name, _, args)) = called(x) else {
            return;
        };
        let who = on.map(last_of).unwrap_or_default();
        if name == "Response" || who == "Response" {
            self.answered(s, name, args);
            return;
        }
        let first = args.first().map(|a| &a.v);
        match name {
            "upgrade" if who == "WebSocketTransformer" => {
                s.fresh(&[101], None, None);
                s.send();
            }
            // `throw AlfredException(404, {..})`
            "AlfredException" => {
                let body = plain(args, 1).map(|x| s.schema(x));
                let plain = body.as_ref().is_some_and(|b| *b == text());
                let mime = body.is_some().then_some(if plain { TEXT } else { JSON });
                for code in first.map(|x| s.statuses(x)).unwrap_or_default() {
                    s.answer(code, mime, body.clone());
                }
            }
            "AngelHttpException" => {
                let code = label(args, "statusCode").map(|x| s.statuses(x));
                self.angel_error(s, code.unwrap_or_else(|| vec![500]));
            }
            _ if who == "AngelHttpException" => {
                self.angel_error(s, status_code(name).into_iter().collect());
            }
            _ if !outgoing(x) => {}
            "json" | "serialize" => {
                let schema = first.map(|x| s.schema(x));
                s.set_mime(JSON);
                s.set_schema(schema.unwrap_or_else(model::unknown_schema));
                s.send();
            }
            "send" | "write" | "writeln" | "add" => {
                if let Some(x) = first {
                    let (mime, schema) = self.content(s, x);
                    if let Some(mime) = mime {
                        s.set_mime(&mime);
                    }
                    s.set_schema(schema);
                }
            }
            "render" => {
                s.set_mime(HTML);
                s.set_schema(text());
                s.send();
            }
            "redirect" => {
                let code = label(args, "statusCode").or_else(|| label(args, "code"));
                let code = code.map(|x| s.statuses(x)).filter(|c| !c.is_empty());
                s.fresh(&code.unwrap_or_else(|| vec![302]), None, None);
                s.send();
            }
            "download" | "sendFile" | "streamFile" => {
                let name = first.and_then(|x| file_name(s, x));
                self.file(s, name.as_deref());
                s.send();
            }
            "setContentTypeFromExtension" | "contentType" => {
                if let Some(mime) = first.and_then(|x| mime_of(s, x)) {
                    s.set_mime(&mime);
                }
            }
            "close" => s.send(),
            _ => {}
        }
    }

    fn angel_error(&self, s: &mut Scan<'_, '_>, codes: Vec<i64>) {
        let error = json!({"type": "object", "properties": {
            "is_error": {"type": "boolean"}, "status_code": {"type": "integer"},
            "message": {"type": "string"},
            "errors": {"type": "array", "items": {"type": "string"}}
        }});
        for code in codes {
            // JSON only for those who ask for it.
            s.answer(code, Some(HTML), Some(text()));
            s.answer(code, Some(JSON), Some(error.clone()));
        }
    }

    /// The answer is a file; the end of its name says what kind.
    fn file(&self, s: &mut Scan<'_, '_>, name: Option<&str>) {
        let of = file_reply(name);
        s.set_mime(of.mime.as_deref().unwrap_or(BYTES));
        s.set_schema(of.schema.unwrap_or_else(binary));
    }

    /// A value that is given back and not a response yet.
    fn value(&self, s: &mut Scan<'_, '_>, x: &X) {
        let x = s.origin(x);
        // `Future.value(Response(..))`
        if let Some((Some(on), "value" | "sync", _, args)) = called(&x) {
            if last_of(on) == "Future" {
                if let Some(a) = args.first() {
                    self.value(s, &a.v);
                }
                return;
            }
        }
        // `webSocketHandler(..)(context)`
        if let E::Call(f, _) = &x.e {
            let made = s.origin(f);
            if matches!(called(&made), Some((_, "webSocketHandler", ..))) {
                s.fresh(&[101], None, None);
                s.send();
                return;
            }
        }
        let waits = s
            .drafts
            .iter()
            .any(|d| !d.sent && (d.schema.is_some() || d.status.is_some()));
        if matches!(s.fw, "alfred" | "angel3") {
            let quiet = matches!(
                &x.e,
                E::Null | E::Bool(_) | E::Assign(..) | E::Other(_) | E::Let(..)
            ) || (outgoing(&x) && !matches!(x.e, E::Index(..)));
            if quiet {
                if waits {
                    s.send();
                }
                return;
            }
            let ty = s.ty(&x).map(|t| t.inside(LATER).clone());
            if ty.as_ref().is_some_and(|t| t.is(&["void"])) {
                return;
            }
            let file = ty
                .as_ref()
                .is_some_and(|t| t.is(&["File", "Directory", "Stream", "Uint8List"]))
                || matches!(called(&x), Some((None, "File" | "Directory", ..)));
            if matches!(called(&x), Some((None, "WebSocketSession", ..))) {
                s.fresh(&[101], None, None);
            } else if file {
                let name = file_name(s, &x);
                self.file(s, name.as_deref());
            } else {
                let (known, schema) = self.content(s, &x);
                // Alfred writes the JSON of an object of the program as text.
                let object = s.fw == "alfred"
                    && last_of(&x) != "toJson"
                    && ty.as_ref().is_some_and(|t| {
                        s.sink.p.method(&t.inside(&["?"]).name, "toJson").is_some()
                    });
                let usual = if s.fw == "alfred" && (object || schema == text()) {
                    TEXT
                } else {
                    JSON
                };
                let set = s.drafts.first().and_then(|d| d.mime.clone());
                s.set_mime(&known.or(set).unwrap_or_else(|| usual.to_owned()));
                s.set_schema(schema);
            }
            s.send();
            return;
        }
        let made = s.drafts.iter().any(|d| !d.sent && *d != Default::default());
        if made {
            s.send();
        } else if !matches!(
            &x.e,
            E::Null | E::Other(_) | E::Let(..) | E::Assign(..) | E::Branch(..)
        ) {
            s.unclear(None);
        }
    }
}

impl Body for DartBody {
    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        match &x.e {
            E::Call(..) => {
                if !self.asks(s, x) {
                    self.answers(s, x);
                }
            }
            E::Index(base, args) => self.index(s, base, args, None),
            E::As(inner, ty) => {
                let ty = ty.inside(&["?"]);
                if let E::Index(base, args) = &inner.e {
                    self.index(s, base, args, Some(ty));
                }
            }
            E::Dot(Some(base), name, _) => match &**name {
                "authorization" | "bearer" if last_of(base) == "headers" && !outgoing(base) => {
                    s.out.logins.push(Login::Needs(vec![Scheme::Bearer]));
                }
                _ => {
                    if let Some(mime) = self.body_of(s, x) {
                        s.take(mime, model::unknown_schema());
                    }
                }
            },
            E::Assign(to, v) => {
                let E::Dot(Some(base), name, _) = &to.e else {
                    return;
                };
                match &**name {
                    "statusCode" => {
                        let codes = s.statuses(v);
                        s.set_status(&codes);
                    }
                    "contentType" if outgoing(base) || matches!(base.e, E::It) => {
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
        // `=> throw NotFoundException()` was read as an answer of its own.
        if let Some((on, name, ..)) = called(x) {
            let who = on.map(last_of).unwrap_or_default();
            let thrown = |n: &str| n.ends_with("Exception") || n.ends_with("Error");
            // `throw AngelHttpException.notFound()`
            if thrown(name) || thrown(&who) {
                return;
            }
        }
        self.value(s, x);
    }

    fn passes(&self, f: &Func) -> bool {
        f.params.iter().any(|p| p.ty.find(CARRIERS).is_some())
            || f.ret
                .as_ref()
                .is_some_and(|t| t.find(&["Response"]).is_some())
    }

    fn leaf(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        let sent = |mime: &str| if mime == MULTIPART { text() } else { json!({}) };
        match &x.e {
            E::Index(base, args) => {
                let from = s.origin(base);
                let who = last_of(&from);
                let key = args.first().and_then(|a| s.text(&a.v));
                match who.as_str() {
                    "params" | "variables" | "pathParameters" | "raw" => self.of_path(&key?),
                    "queryParameters" | "query" | "headers" | "cookies" | "fields" => Some(text()),
                    _ => self.within(s, x, 0).map(sent),
                }
            }
            E::Dot(Some(base), name, _) => match &**name {
                "method"
                    if s.ty(base).is_some_and(|t| t.is(CARRIERS))
                        || last_of(base).starts_with("req") =>
                {
                    Some(text())
                }
                "filename" | "name" if self.upload(s, base) => Some(text()),
                // All parameters of the path in one object.
                "params" | "pathParameters"
                    if last_of(base).starts_with("req") && !self.names.is_empty() =>
                {
                    let props = self.names.iter();
                    let props = props.map(|n| (n.clone(), self.of_path(n).unwrap_or_else(text)));
                    Some(model::object_schema(props.collect(), self.names.clone()))
                }
                _ => self.body_of(s, x).map(|_| json!({})),
            },
            E::Call(..) => {
                let (on, name, ..) = called(x)?;
                let who = on.map(last_of).unwrap_or_default();
                match (&*who, name) {
                    ("headers", "value" | "getHeaderValue") => Some(text()),
                    _ => self.body_of(s, x).map(|_| json!({})),
                }
            }
            E::Name(parts, _) if &*parts[0] == BODY => Some(json!({})),
            _ => None,
        }
    }

    fn body_of(&self, s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        let request = |x: &X| {
            let last = last_of(x);
            last.starts_with("req") || last == "body"
        };
        let kind = if self.uploads { MULTIPART } else { JSON };
        match &x.e {
            E::Name(parts, _) if &*parts[0] == BODY => Some(kind),
            E::As(x, _) => self.body_of(s, &s.origin(x)),
            E::Dot(Some(base), name, _) if !outgoing(base) => match (s.fw, &**name) {
                ("alfred", "body" | "bodyAsJsonMap" | "bodyAsJsonList") if request(base) => {
                    Some(kind)
                }
                ("angel3", "bodyAsMap" | "bodyAsList" | "bodyAsObject") => Some(kind),
                _ => None,
            },
            E::Call(f, args) => {
                let E::Dot(Some(base), name, _) = &f.e else {
                    let decodes = f.path().is_some_and(|p| p == "jsonDecode");
                    return decodes.then(|| self.text_of(s, args)).flatten();
                };
                match &**name {
                    "decode" if matches!(last_of(base).as_str(), "json" | "JSON") => {
                        self.text_of(s, args)
                    }
                    "json" if args.is_empty() && request(base) => Some(JSON),
                    "decode" | "as" if s.fw == "conduit" && last_of(base) == "body" => Some(JSON),
                    "formData" if args.is_empty() => Some(MULTIPART),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, head: Option<&X>, pat: &Toks) -> Vec<String> {
        let about = head.is_some_and(on_method) || pat.iter().any(|t| t.is("method"));
        if !about || pat.iter().any(|t| t.is("&&")) {
            return Vec::new();
        }
        let named: Vec<String> = pat
            .iter()
            .filter(|t| matches!(t.k, K::Id | K::Str))
            .filter_map(|t| method_name(&t.s))
            .collect();
        if !pat.iter().any(|t| t.is("!=")) || named.is_empty() {
            return named;
        }
        // For every other method.
        let all = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
        let others = all.iter().filter(|m| !named.iter().any(|n| n == *m));
        others.map(ToString::to_string).collect()
    }
}

impl DartBody {
    /// Whether the text that is decoded is that of the request.
    fn text_of(&self, s: &Scan<'_, '_>, args: &[Arg]) -> Option<&'static str> {
        let x = s.origin(&args.first()?.v);
        let mut found = false;
        walk(&x, &mut |x| {
            let E::Call(f, _) = &x.e else { return };
            if let E::Dot(Some(base), name, _) = &f.e {
                let reads = matches!(&**name, "readAsString" | "body" | "readBody" | "bodyAsText");
                found |= reads && !outgoing(base);
            }
        });
        found.then_some(JSON)
    }
}
