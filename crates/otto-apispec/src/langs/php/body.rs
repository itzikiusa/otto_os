//! What the bodies of PHP handlers take and answer.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use serde_json::{json, Value};

use super::eloquent::{queried, MODELS};
use super::schema::{class_in, nested, rule, Rule, RESOURCES};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::K;
use crate::langs::tokens::out::{
    binary, reply, settle, text, Basic, Lang, Login, Step, BYTES, FORM, HTML, JSON, MULTIPART,
};
use crate::langs::tokens::scan::{called, Body, Scan, BODY};
use crate::langs::tokens::syn::{Arg, Ex, Func, Toks, Ty, E, X};
use crate::langs::tokens::value::V;
use crate::model::{self, Place, Reply, Request, Scheme};

#[derive(Default)]
pub(super) struct PhpBody {
    /// The array with the parameters of the path that Slim hands over.
    pub args: Option<Rc<str>>,
    /// The parameters of the path.
    pub names: Vec<String>,
    /// Parameters of the path the program looks up itself.
    pub bound: Vec<String>,
    /// What the rules of the handler say about the values of the request.
    told: RefCell<Option<Value>>,
    /// What is called, not read: `$request->input` in `$request->input('x')`.
    methods: RefCell<HashSet<*const Ex>>,
    /// The body is read as JSON, whatever the request says it is.
    only_json: Cell<bool>,
}

/// Parts of a request in Symfony that hold values by name.
const BAGS: &[&str] = &[
    "query",
    "request",
    "headers",
    "cookies",
    "attributes",
    "files",
    "server",
];

/// Text by name.
fn texts() -> Value {
    json!({"type": "object", "additionalProperties": {"type": "string"}})
}

/// Whether some file of the program has the word.
fn anywhere(s: &Scan<'_, '_>, word: &str) -> bool {
    let p = s.sink.p;
    (0..p.files.len()).any(|f| p.uses(f as u32, &[word]))
}

/// A cast or a usual value around what is read.
fn bare(x: &X) -> X {
    match &x.e {
        E::As(inner, _) => bare(inner),
        E::Bin(op, a, _) if matches!(&**op, "??" | "?:") => bare(a),
        _ => Rc::clone(x),
    }
}

/// What was put together about one answer.
struct Answer {
    statuses: Vec<i64>,
    mime: Option<String>,
    schema: Option<Value>,
}

impl Answer {
    fn of(status: i64, mime: &str, schema: Value) -> Self {
        Self {
            statuses: vec![status],
            mime: Some(mime.to_owned()),
            schema: Some(schema),
        }
    }

    fn empty(status: i64) -> Self {
        Self {
            statuses: vec![status],
            mime: None,
            schema: None,
        }
    }
}

fn last_of(x: &X) -> &str {
    match &x.e {
        E::Dot(_, name, _) => name,
        E::Name(parts, _) => parts.last().map_or("", |p| p),
        E::Call(f, _) => last_of(f),
        _ => "",
    }
}

/// Whether the methods of an operation send a body.
fn sends(s: &Scan<'_, '_>) -> bool {
    s.methods
        .iter()
        .any(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH"))
}

fn is_request(s: &Scan<'_, '_>, x: &X) -> bool {
    match &x.e {
        E::Call(f, args) if args.is_empty() => last_of(f) == "request",
        E::Dot(Some(_), name, _) => &**name == "request",
        E::Name(parts, _) => {
            matches!(&*parts[0], "$request" | "$req")
                || s.ty(x).is_some_and(|t| t.name.ends_with("Request"))
        }
        _ => false,
    }
}

/// The status an exception is answered with.
fn thrown(name: &str) -> Option<i64> {
    let has = |w: &str| name.contains(w);
    if !name.ends_with("Exception") {
        return None;
    }
    Some(if has("NotFound") {
        404
    } else if has("AccessDenied") || has("Forbidden") || has("Authorization") {
        403
    } else if has("Unauthorized") || has("Authentication") {
        401
    } else if has("BadRequest") {
        400
    } else if has("Conflict") {
        409
    } else if has("Validation") || has("Unprocessable") {
        422
    } else if has("TooManyRequests") {
        429
    } else if has("MethodNotAllowed") {
        405
    } else if has("GoneHttp") || has("HttpGone") {
        410
    } else {
        return None;
    })
}

fn type_named(name: &str) -> Option<Ty> {
    let of = match name {
        "integer" | "int" | "getInt" => "int",
        "float" => "float",
        "boolean" | "getBoolean" => "bool",
        "date" => "DateTime",
        _ => return None,
    };
    Some(Ty::new(of, Vec::new()))
}

impl PhpBody {
    fn named(s: &mut Scan<'_, '_>, name: &str, ty: Option<&Ty>) {
        if !sends(s) {
            s.param(Place::Query, name, ty, false);
            return;
        }
        let schema = ty.map_or_else(|| json!({}), |t| s.sink.schema(t, s.l.file));
        s.field(Self::parsed(s), name, schema);
    }

    /// The kind of body the framework takes apart by itself.
    fn parsed(s: &Scan<'_, '_>) -> &'static str {
        match s.fw {
            "slim" if !anywhere(s, "addBodyParsingMiddleware") => FORM,
            _ => JSON,
        }
    }

    /// Put the bodies of the request in order once the handler is read.
    pub fn gather(&self, fw: &str, request: &mut Request) {
        // Laravel reads a form where it reads JSON, and so does Slim when it is told to.
        settle(
            request,
            matches!(fw, "laravel" | "slim") && !self.only_json.get(),
        );
    }

    /// An answer the framework makes for an exception.
    fn refuse(s: &mut Scan<'_, '_>, code: i64) {
        match s.fw {
            "laravel" => {
                let told = model::object_schema(vec![("message".to_owned(), text())], Vec::new());
                s.answer(code, Some(JSON), Some(told));
                // Who does not ask for JSON gets a page.
                if !anywhere(s, "shouldRenderJsonWhen") {
                    s.answer(code, Some(HTML), Some(text()));
                }
            }
            "symfony" | "slim" => s.answer(code, Some(HTML), Some(text())),
            _ => s.unclear(Some(code)),
        }
    }

    /// Whether an expression is the whole body, taken apart.
    fn whole_body(s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        let x = bare(x);
        if let E::Name(parts, _) = &x.e {
            return match &*parts[0] {
                BODY => Some(Self::parsed(s)),
                "$_POST" => Some(FORM),
                _ => None,
            };
        }
        let (on, name, _, args) = called(&x)?;
        let Some(on) = on else {
            let from = args.first().map(|a| bare(&s.origin(&a.v)))?;
            let raw = matches!(last_of(&from), "getContent" | "getContents" | "getBody")
                || matches!(called(&from), Some((None, "file_get_contents", _, [a, ..]))
                    if s.text(&a.v).is_some_and(|t| t == "php://input"));
            return (name == "json_decode" && raw).then_some(JSON);
        };
        if !is_request(s, on) {
            return None;
        }
        match (name, args.is_empty()) {
            ("getParsedBody" | "all", true) => Some(Self::parsed(s)),
            ("toArray" | "getPayload" | "json", true) => Some(JSON),
            _ => None,
        }
    }

    /// The keys that lead from the body to a value inside it.
    fn way(s: &Scan<'_, '_>, x: &X, depth: u8) -> Option<(&'static str, Vec<Step>)> {
        let x = bare(&s.origin(x));
        if let Some(mime) = Self::whole_body(s, &x) {
            return Some((mime, Vec::new()));
        }
        let E::Index(base, args) = &x.e else {
            return None;
        };
        if depth > 8 {
            return None;
        }
        let (mime, mut way) = Self::way(s, base, depth + 1)?;
        way.push(s.step(args)?);
        Some((mime, way))
    }

    /// The fields the rules of a request class name.
    fn form(s: &mut Scan<'_, '_>, ty: &Ty) -> Option<Vec<Rule>> {
        let p = s.sink.p;
        let f = p
            .method(&ty.name, "rules")
            .filter(|_| p.is_a(&ty.name, &["FormRequest"]))?;
        let body = f.body();
        let given = body.iter().find_map(|x| match &x.e {
            E::Return(Some(v)) => Some(Rc::clone(v)),
            _ => None,
        })?;
        Self::listed(s, &given)
    }

    /// What is known about a field of the request before it is read.
    fn input(&self, name: &str) -> Value {
        let told = self.told.borrow();
        let known = told.as_ref().and_then(|t| t.get("properties")?.get(name));
        known.cloned().unwrap_or_else(|| json!({}))
    }

    /// What a call on the request gives.
    fn asked(&self, s: &mut Scan<'_, '_>, on: &X, name: &str, args: &[Arg]) -> Option<Value> {
        let first = args.first().map(|a| Rc::clone(&a.v));
        let key = first.as_ref().and_then(|x| s.text(x));
        if name == "json" {
            self.only_json.set(true);
        }
        if let ("route", Some(key)) = (name, &key) {
            if !self.names.contains(key) {
                return Some(json!({"type": "string", "nullable": true}));
            }
        }
        let typed = |name: &str| type_named(name).map(|t| super::schema::Php::default().basic(&t));
        Some(match (name, key) {
            ("query" | "cookie" | "header" | "post" | "server" | "route", None)
                if args.is_empty() =>
            {
                texts()
            }
            ("getQueryParams" | "getCookieParams" | "getServerParams", _) => texts(),
            (
                "query"
                | "cookie"
                | "header"
                | "post"
                | "route"
                | "server"
                | "getQueryParam"
                | "string"
                | "str"
                | "getHeaderLine"
                | "getCookieParam"
                | "method"
                | "getMethod"
                | "path"
                | "url"
                | "fullUrl"
                | "ip"
                | "userAgent"
                | "bearerToken"
                | "getContent"
                | "getLocale"
                | "getPathInfo"
                | "getRequestUri"
                | "getClientIp"
                | "getHost"
                | "getScheme"
                | "getUri"
                | "getRequestFormat"
                | "getPreferredLanguage"
                | "host"
                | "root",
                _,
            ) => text(),
            ("integer" | "float" | "boolean" | "date", _) => match typed(name)? {
                Basic::Value(of) => of,
                _ => return None,
            },
            (
                "has" | "filled" | "missing" | "isMethod" | "hasFile" | "is" | "ajax"
                | "expectsJson" | "wantsJson" | "hasHeader" | "isXmlHttpRequest" | "isJson",
                _,
            ) => json!({"type": "boolean"}),
            ("enum", _) => {
                let ty = args.get(1).and_then(|a| class_in(&a.v))?;
                s.sink.schema(&ty, s.l.file)
            }
            ("validate", _) => {
                let all = Self::listed(s, &first?)?;
                let of = nested(all);
                self.told.replace(Some(of.clone()));
                of
            }
            ("validated" | "safe", _) => {
                let ty = s.ty(on)?;
                if let Some(all) = Self::form(s, &ty) {
                    self.told.replace(Some(nested(all)));
                }
                match (key_of(args, s), self.told.borrow().clone()) {
                    (Some(key), _) => self.input(&key),
                    (None, of) => of.unwrap_or_else(|| json!({})),
                }
            }
            ("input" | "get" | "json" | "getParsedBodyParam" | "getParam", Some(key)) => {
                if let Some(all) = s.ty(on).and_then(|ty| Self::form(s, &ty)) {
                    self.told.replace(Some(nested(all)));
                }
                self.input(&key)
            }
            (
                "input" | "all" | "json" | "toArray" | "getParsedBody" | "only" | "except"
                | "collect" | "getPayload" | "getAttribute" | "user" | "getSession" | "session",
                _,
            ) => json!({}),
            _ => return None,
        })
    }

    /// Gives whether a call read something of the request.
    fn asks(s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, _, args)) = called(x) else {
            return false;
        };
        let key = args.first().and_then(|a| s.text(&a.v));
        let Some(on) = on else {
            match (name, key) {
                // `request('name')`
                ("request", Some(key)) => Self::named(s, &key, None),
                ("make" | "validate", _) if args.len() > 1 && first_part(x) == "Validator" => {
                    Self::rules(s, &args[1].v);
                }
                ("json_decode", _) => {
                    if Self::whole_body(s, x).is_some() {
                        s.take(JSON, json!({}));
                    }
                }
                _ => return false,
            }
            return true;
        };
        if name == "validate" && args.len() > 1 && !is_request(s, on) {
            Self::rules(s, &args[1].v);
            return true;
        }
        if name == "deserialize" && args.len() > 1 {
            if let Some(ty) = class_in(&args[1].v) {
                let schema = s.sink.schema(&ty, s.l.file);
                s.take_type(JSON, schema);
            }
            return true;
        }
        if name == "handleRequest" {
            s.take(FORM, json!({}));
            return true;
        }
        // `$request->query->get('page')`
        if let (E::Dot(Some(base), bag, _), Some(key)) = (&on.e, &key) {
            if is_request(s, base) && name.starts_with(['g', 'h']) {
                let ty = type_named(name);
                match &**bag {
                    "query" => s.param(Place::Query, key, ty.as_ref(), false),
                    "headers" => s.param(Place::Header, key, None, false),
                    "cookies" => s.param(Place::Cookie, key, None, false),
                    "files" => s.field(MULTIPART, key, binary()),
                    "request" => {
                        let schema = ty.map_or_else(text, |t| s.sink.schema(&t, s.l.file));
                        s.field(FORM, key, schema);
                    }
                    _ => return false,
                }
                return true;
            }
        }
        if let (true, "get", Some(key)) = (last_of(on) == "getPayload", name, &key) {
            s.field(JSON, key, json!({}));
            return true;
        }
        if !is_request(s, on) {
            return false;
        }
        match (name, key) {
            ("query" | "getQueryParam", Some(key)) => s.param(Place::Query, &key, None, false),
            ("header" | "getHeaderLine" | "getHeader" | "hasHeader", Some(key)) => {
                s.param(Place::Header, &key, None, false);
            }
            ("cookie" | "getCookieParam", Some(key)) => s.param(Place::Cookie, &key, None, false),
            ("file" | "hasFile", Some(key)) => s.field(MULTIPART, &key, binary()),
            ("bearerToken", _) => s.out.logins.push(Login::Needs(vec![Scheme::Bearer])),
            ("post" | "getParsedBodyParam", Some(key)) => s.field(FORM, &key, text()),
            ("getParam" | "params", Some(key)) => Self::named(s, &key, None),
            (
                "input" | "get" | "string" | "str" | "integer" | "boolean" | "float" | "date"
                | "enum" | "has" | "filled" | "json" | "array" | "whenFilled",
                Some(key),
            ) => {
                let ty = match name {
                    "string" | "str" => Some(Ty::new("string", Vec::new())),
                    "enum" => args.get(1).and_then(|a| class_in(&a.v)),
                    _ => type_named(name),
                };
                Self::named(s, &key, ty.as_ref());
            }
            ("validate", _) if !args.is_empty() => Self::rules(s, &args[0].v),
            ("only", _) => {
                for a in args {
                    let all = match &a.v.e {
                        E::List(all) => all.clone(),
                        _ => vec![Rc::clone(&a.v)],
                    };
                    for x in all {
                        if let Some(key) = s.text(&x) {
                            Self::named(s, &key, None);
                        }
                    }
                }
            }
            ("all" | "toArray" | "getParsedBody" | "getPayload", _) if sends(s) => {
                let mime = Self::whole_body(s, x).unwrap_or(JSON);
                s.take(mime, json!({}));
            }
            ("getContent", _) if sends(s) => s.take_raw(),
            _ => return false,
        }
        true
    }

    /// `$request->getQueryParams()['page']`, `$_GET['page']`
    fn key(s: &mut Scan<'_, '_>, base: &X, key: &str) {
        let from = bare(&s.origin(base));
        if let Some((mime, way)) = Self::way(s, &from, 0) {
            let mut way = way;
            way.push(Step::Key(key.to_owned()));
            let of = if mime == FORM { text() } else { json!({}) };
            s.inside(mime, &way, of);
            return;
        }
        match last_of(&from) {
            "getQueryParams" | "$_GET" => s.param(Place::Query, key, None, false),
            "getCookieParams" | "$_COOKIE" => s.param(Place::Cookie, key, None, false),
            "getUploadedFiles" | "$_FILES" => s.field(MULTIPART, key, binary()),
            _ => {}
        }
    }

    // ----- validation -----

    fn words(s: &mut Scan<'_, '_>, x: &X) -> (Vec<String>, Option<Value>) {
        let mut out = Vec::new();
        let mut known = None;
        let all = match &x.e {
            E::List(all) => all.clone(),
            _ => vec![Rc::clone(x)],
        };
        for one in all {
            if let Some(t) = s.text(&one) {
                // A pattern may hold the sign that separates the rules.
                if t.starts_with("regex:") || matches!(x.e, E::List(_)) {
                    out.push(t);
                } else {
                    out.extend(t.split('|').map(str::to_owned));
                }
                continue;
            }
            let Some((_, name, _, args)) = called(&one) else {
                continue;
            };
            let first = args.first().map(|a| &a.v);
            match (name.to_ascii_lowercase().as_str(), first) {
                ("in", Some(x)) => {
                    if let E::List(all) = &x.e {
                        let all: Vec<String> = all.iter().filter_map(|x| s.text(x)).collect();
                        out.push(format!("in:{}", all.join(",")));
                    }
                }
                ("enum", Some(x)) => {
                    known = class_in(x).map(|ty| s.sink.schema(&ty, s.l.file));
                }
                _ => {}
            }
        }
        (out, known)
    }

    fn listed(s: &mut Scan<'_, '_>, x: &X) -> Option<Vec<Rule>> {
        let x = s.origin(x);
        let E::Map(pairs) = &x.e else { return None };
        let mut all: Vec<Rule> = Vec::new();
        for (k, v) in pairs {
            let Some(name) = s.text(k) else { continue };
            let (words, known) = Self::words(s, v);
            let mut one = rule(&name, &words);
            if let Some(schema) = known {
                one.schema = schema;
            }
            all.push(one);
        }
        Some(all)
    }

    pub fn rules(s: &mut Scan<'_, '_>, x: &X) {
        match Self::listed(s, x) {
            Some(all) => Self::ruled(s, all),
            None if sends(s) => s.take(JSON, json!({})),
            None => {}
        }
    }

    fn ruled(s: &mut Scan<'_, '_>, all: Vec<Rule>) {
        if s.fw == "laravel" && !all.is_empty() {
            let schema = json!({"type": "object", "properties": {
                "message": {"type": "string"},
                "errors": {"type": "object",
                    "additionalProperties": {"type": "array", "items": {"type": "string"}}}
            }});
            s.answer(422, Some(JSON), Some(schema));
        }
        if !sends(s) {
            for r in all.into_iter().filter(|r| !r.name.contains('.')) {
                s.param_as(Place::Query, &r.name, r.schema, r.required);
            }
            return;
        }
        let mime = if all.iter().any(|r| r.file) {
            MULTIPART
        } else {
            JSON
        };
        s.take(mime, nested(all));
    }

    // ----- answers -----

    /// What an expression answers, when it is a response.
    fn answer(s: &mut Scan<'_, '_>, x: &X, depth: u8) -> Option<Answer> {
        if depth > 12 {
            return None;
        }
        let x = s.origin(x);
        let (on, name, _, args) = called(&x)?;
        let content = |a: &&Arg| !matches!(a.label.as_deref(), Some("status" | "headers" | "code"));
        let first = args.first().filter(content).map(|a| Rc::clone(&a.v));
        let codes = |s: &Scan<'_, '_>, i: usize, usual: i64| {
            let all = args
                .iter()
                .find(|a| a.label.as_deref() == Some("status"))
                .or_else(|| args.get(i))
                .map(|a| s.statuses(&a.v))
                .unwrap_or_default();
            if all.is_empty() {
                vec![usual]
            } else {
                all
            }
        };
        let data = |s: &mut Scan<'_, '_>| match &first {
            Some(x) => Self::value(s, x),
            None => json!({"type": "object"}),
        };
        if let Some(on) = on {
            if matches!(name, "setStatusCode" | "withStatus" | "setStatus") {
                let mut inner =
                    Self::answer(s, on, depth + 1).unwrap_or_else(|| Answer::empty(200));
                inner.statuses = codes(s, 0, 200);
                return Some(inner);
            }
            if name == "header" && args.len() > 1 {
                let mut inner = Self::answer(s, on, depth + 1)?;
                if s.text(&args[0].v)
                    .is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
                {
                    let mime = s.text(&args[1].v);
                    inner.mime = mime.map(|m| plain(&m)).or(inner.mime);
                }
                return Some(inner);
            }
        }
        Some(match name {
            "json" | "jsonp" | "withJson" | "JsonResponse" => Answer {
                statuses: codes(s, 1, 200),
                mime: Some(JSON.to_owned()),
                schema: Some(data(s)),
            },
            "noContent" => Answer::empty(codes(s, 0, 204)[0]),
            "response" | "Response" | "make"
                if !args.is_empty() && first_part(&x) != "Validator" =>
            {
                if let Some(resource) = Self::resource(s, &x) {
                    return Some(resource);
                }
                let Some(first) = first.as_ref() else {
                    return Some(Answer::empty(codes(s, 1, 200)[0]));
                };
                if name == "make" && on.is_none() {
                    return None;
                }
                let schema = Self::value(s, first);
                let headers = args
                    .iter()
                    .find(|a| a.label.as_deref() == Some("headers"))
                    .or_else(|| args.get(2))
                    .map(|a| s.origin(&a.v));
                let stated = headers.as_ref().and_then(|h| content_type(s, h));
                let plain = schema.get("type").and_then(Value::as_str) == Some("string")
                    || model::is_unknown_schema(&schema);
                let mime = stated.unwrap_or_else(|| (if plain { HTML } else { JSON }).to_owned());
                let nothing =
                    matches!(&first.e, E::Null) || s.text(first).is_some_and(|t| t.is_empty());
                Answer {
                    statuses: codes(s, 1, 200),
                    mime: (!nothing).then_some(mime),
                    schema: (!nothing).then(|| if plain { text() } else { schema }),
                }
            }
            "Response" => Answer::empty(200),
            "view" | "render" | "renderForm" | "renderView" => Answer::of(200, HTML, text()),
            "redirect" | "redirectToRoute" | "RedirectResponse" | "withRedirect" | "back"
            | "to_route" | "away" | "intended" | "route" | "action" | "refresh" => {
                let at = if matches!(name, "route" | "redirectToRoute" | "to_route" | "action") {
                    2
                } else {
                    1
                };
                let status = codes(s, at, 302)[0];
                if s.fw == "slim" {
                    Answer::empty(status)
                } else {
                    // The page says where to go for those who do not follow.
                    Answer::of(status, HTML, text())
                }
            }
            "download" | "file" | "BinaryFileResponse" | "StreamedResponse" | "stream"
            | "streamDownload" => Answer::of(200, BYTES, binary()),
            _ => {
                if let Some(resource) = Self::resource(s, &x) {
                    return Some(resource);
                }
                // Calls that only add to the response before them.
                return Self::answer(s, on?, depth + 1);
            }
        })
    }

    /// `new UserResource($user)`, `UserResource::collection($users)`
    fn resource(s: &mut Scan<'_, '_>, x: &X) -> Option<Answer> {
        let E::Call(f, args) = &x.e else { return None };
        let E::Name(parts, _) = &f.e else { return None };
        let (class, many) = match &parts[..] {
            [.., class, how] if &**how == "collection" => (class, true),
            [.., class, how] if &**how == "make" => (class, false),
            [.., class] => (class, false),
            [] => return None,
        };
        let p = s.sink.p;
        if !p.is_a(class, RESOURCES) || !p.types.contains_key(class) {
            return None;
        }
        let of = args.first().map(|a| s.origin(&a.v));
        let last = of.as_ref().map_or("", |x| last_of(x)).to_owned();
        let one = s.sink.schema(&Ty::new(class, Vec::new()), s.l.file);
        let inner = if many {
            json!({"type": "array", "items": one})
        } else {
            one
        };
        // `public static $wrap = null;`
        let own = p.decl(class, s.l.file).and_then(|d| {
            let field = d.fields.iter().find(|f| &*f.name == "wrap")?;
            field.default.clone()
        });
        let wrap = match own.as_ref().map(|x| &x.e) {
            Some(E::Str(name)) => Some(name.to_string()),
            Some(_) => None,
            None => (!anywhere(s, "withoutWrapping")).then(|| "data".to_owned()),
        };
        let paged = many && last.to_ascii_lowercase().ends_with("paginate");
        let wrap = wrap.or_else(|| paged.then(|| "data".to_owned()));
        let schema = match wrap {
            Some(name) => {
                let mut props = vec![(name.clone(), inner)];
                if paged {
                    props.push(("links".to_owned(), json!({"type": "object"})));
                    props.push(("meta".to_owned(), json!({"type": "object"})));
                }
                model::object_schema(props, vec![name])
            }
            None => inner,
        };
        // A model that was just made is answered as such.
        let new = !many && matches!(&*last, "create" | "firstOrCreate" | "updateOrCreate");
        Some(Answer::of(if new { 201 } else { 200 }, JSON, schema))
    }

    /// The page of a query: `Album::where(..)->paginate(20)`.
    fn page(s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        let x = s.origin(x);
        let (ty, last) = queried(s.sink.p, &x)?;
        if !last.to_ascii_lowercase().ends_with("paginate") {
            return None;
        }
        let one = s.sink.schema(&ty, s.l.file);
        let number = || json!({"type": "integer"});
        let link = || json!({"type": "string", "nullable": true});
        let mut props = vec![
            ("data".to_owned(), json!({"type": "array", "items": one})),
            ("per_page".to_owned(), number()),
            ("path".to_owned(), text()),
            ("next_page_url".to_owned(), link()),
            ("prev_page_url".to_owned(), link()),
        ];
        if last != "cursorPaginate" {
            props.extend(["current_page", "from", "to"].map(|n| (n.to_owned(), number())));
        }
        if last == "paginate" {
            props.extend(["last_page", "total"].map(|n| (n.to_owned(), number())));
        }
        Some(model::object_schema(props, vec!["data".to_owned()]))
    }

    fn value(s: &mut Scan<'_, '_>, x: &X) -> Value {
        // Text that holds JSON.
        let from = s.origin(x);
        if let Some((None, "json_encode", _, [one, ..])) = called(&from) {
            let one = Rc::clone(&one.v);
            return Self::value(s, &one);
        }
        if let Some(page) = Self::page(s, x) {
            return page;
        }
        s.schema(x)
    }

    /// Answers that end the handler wherever they stand.
    fn stops(s: &mut Scan<'_, '_>, x: &X) {
        let Some((on, name, _, args)) = called(x) else {
            return;
        };
        let code =
            |s: &Scan<'_, '_>, i: usize| args.get(i).map(|a| s.statuses(&a.v)).unwrap_or_default();
        let codes = match (on, name) {
            (None, "abort") | (Some(_), "abort" | "halt") => code(s, 0),
            (None, "abort_if" | "abort_unless") => code(s, 1),
            (_, "findOrFail" | "firstOrFail" | "createNotFoundException") => vec![404],
            (_, "createAccessDeniedException") => vec![403],
            (None, "HttpException") => code(s, 0),
            (_, "denyAccessUnlessGranted" | "authorize") => {
                if name == "denyAccessUnlessGranted" {
                    s.out.logins.push(Login::Unclear);
                }
                vec![403]
            }
            _ => thrown(name).into_iter().collect(),
        };
        for code in codes {
            Self::refuse(s, code);
        }
    }

    /// Messages of PSR-7 are put together step by step.
    fn message(s: &mut Scan<'_, '_>, x: &X) {
        let Some((Some(on), name, _, args)) = called(x) else {
            return;
        };
        let Some(first) = args.first().map(|a| &a.v) else {
            return;
        };
        match name {
            "write" if last_of(on) == "getBody" || is_response(s, on) => {
                let encoded = matches!(called(&s.origin(first)), Some((None, "json_encode", ..)));
                let schema = Self::value(s, first);
                let set = s.drafts.iter().any(|d| d.mime.is_some());
                if encoded {
                    s.set_mime(JSON);
                    s.set_schema(schema);
                } else {
                    if !set {
                        s.set_mime(HTML);
                    }
                    let known = !model::is_unknown_schema(&schema);
                    s.set_schema(if known { schema } else { text() });
                }
            }
            "withHeader" | "withAddedHeader" if args.len() > 1 => {
                let about = s.text(first).unwrap_or_default();
                if about.eq_ignore_ascii_case("content-type") {
                    if let Some(mime) = s.text(&args[1].v) {
                        s.set_mime(mime.split(';').next().unwrap_or("").trim());
                    }
                } else if about.eq_ignore_ascii_case("location") {
                    for d in s.drafts.iter_mut().filter(|d| d.status.is_none()) {
                        d.status = Some(302);
                    }
                }
            }
            "withStatus" => {
                let codes = s.statuses(first);
                s.set_status(&codes);
            }
            "withJson" => {
                let schema = Self::value(s, first);
                s.set_mime(JSON);
                s.set_schema(schema);
                let codes = args.get(1).map(|a| s.statuses(&a.v)).unwrap_or_default();
                s.set_status(&codes);
            }
            "withRedirect" => {
                let codes = args.get(1).map(|a| s.statuses(&a.v)).unwrap_or_default();
                s.set_status(if codes.is_empty() { &[302] } else { &codes });
            }
            "render" if is_response(s, first) => {
                s.set_mime(HTML);
                s.set_schema(text());
            }
            _ => {}
        }
    }

    /// What the parameters of a handler take from the request.
    pub fn parameters(&self, s: &mut Scan<'_, '_>, f: &Rc<Func>, names: &[String]) {
        for prm in &f.params {
            let name = prm.name().trim_start_matches('$');
            let ty = prm.ty.inside(&["?"]);
            let needed = prm.default.is_none() && !prm.ty.is(&["?"]);
            let here = |n: &String| n == name || s.fw == "laravel" && *n == snake(name);
            if names.iter().any(here) {
                let known = matches!(ty.name.as_str(), "int" | "float" | "bool" | "string")
                    || s.sink
                        .p
                        .decl(&ty.name, f.file)
                        .is_some_and(|d| !d.variants.is_empty());
                if known {
                    s.param(Place::Path, name, Some(ty), true);
                } else if s.sink.p.is_a(&ty.name, MODELS)
                    && s.fw == "laravel"
                    && !self.bound.iter().any(|b| b == name || *b == snake(name))
                {
                    Self::refuse(s, 404);
                }
                continue;
            }
            // The path has no value for it, so Laravel hands over an empty one.
            if s.fw == "laravel" && s.sink.p.is_a(&ty.name, MODELS) {
                if let Some(var) = prm.names.first() {
                    s.l.vars.insert(Rc::clone(var), (None, None));
                    s.l.given.insert(Rc::clone(var), json!({}));
                }
                continue;
            }
            // Doctrine finds an entity by what the path says.
            let entity = s
                .sink
                .p
                .decl(&ty.name, f.file)
                .is_some_and(|d| d.attr(&["Entity"]).is_some());
            if s.fw == "symfony"
                && entity
                && needed
                && prm.attrs.iter().all(|a| a.last() == "MapEntity")
            {
                Self::refuse(s, 404);
            }
            for a in &prm.attrs {
                let own = a.args.iter().find_map(|t| t.text()).unwrap_or(name);
                match a.last() {
                    "MapQueryParameter" => s.param(Place::Query, own, Some(&prm.ty), needed),
                    "MapQueryString" => {
                        let all = s.sink.params_of(&prm.ty, Place::Query, f.file);
                        for p in all.unwrap_or_default() {
                            s.param_as(p.place, &p.name, p.schema, p.required);
                        }
                    }
                    "MapRequestPayload" => {
                        let schema = s.sink.schema(&prm.ty, f.file);
                        s.take(JSON, schema);
                        Self::refuse(s, 422);
                    }
                    "MapUploadedFile" => s.field(MULTIPART, name, binary()),
                    _ => {}
                }
            }
            // A request class of Laravel brings its own rules.
            if s.sink.p.is_a(&ty.name, &["FormRequest"])
                && s.sink.p.method(&ty.name, "rules").is_some()
            {
                match Self::form(s, ty) {
                    Some(all) => Self::ruled(s, all),
                    None if sends(s) => s.take(JSON, json!({})),
                    None => {}
                }
            }
        }
    }
}

/// `$bookCase` takes the value of `{book_case}`.
pub(super) fn snake(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

fn first_part(x: &X) -> &str {
    match &x.e {
        E::Call(f, _) => match &f.e {
            E::Name(parts, _) => parts.iter().rev().nth(1).map_or("", |p| p),
            _ => "",
        },
        _ => "",
    }
}

fn is_response(s: &Scan<'_, '_>, x: &X) -> bool {
    match &x.e {
        E::Name(parts, _) => {
            matches!(&*parts[0], "$response" | "$res")
                || s.ty(x).is_some_and(|t| {
                    t.name.ends_with("Response") || t.name.ends_with("ResponseInterface")
                })
        }
        E::Call(f, _) => match &f.e {
            E::Dot(Some(b), ..) => is_response(s, b),
            _ => false,
        },
        _ => false,
    }
}

/// `['Content-Type' => 'text/plain']`
fn content_type(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    let E::Map(pairs) = &x.e else { return None };
    let (_, v) = pairs.iter().find(|(k, _)| {
        s.text(k)
            .is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
    })?;
    Some(plain(&s.text(v)?))
}

/// A media type without its parameters.
fn plain(mime: &str) -> String {
    mime.split(';').next().unwrap_or("").trim().to_owned()
}

fn key_of(args: &[Arg], s: &Scan<'_, '_>) -> Option<String> {
    args.first().and_then(|a| s.text(&a.v))
}

impl Body for PhpBody {
    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        match &x.e {
            E::Call(..) => {
                if !Self::asks(s, x) {
                    Self::stops(s, x);
                    if s.fw == "slim" {
                        Self::message(s, x);
                    }
                }
            }
            E::Index(base, args) => {
                if let Some(key) = args.first().and_then(|a| s.text(&a.v)) {
                    let base = Rc::clone(base);
                    Self::key(s, &base, &key);
                }
            }
            // `['name' => $name] = $request->all();`
            E::Assign(to, v) => {
                if let E::Map(pairs) = &to.e {
                    let keys: Vec<String> = pairs.iter().filter_map(|(k, _)| s.text(k)).collect();
                    for key in keys {
                        Self::key(s, v, &key);
                    }
                }
            }
            // `$request->name`
            E::Dot(Some(on), name, _) if s.fw == "laravel" && is_request(s, on) => {
                let own = BAGS.contains(&&**name) || matches!(&**name, "session" | "json" | "user");
                if !own
                    && !matches!(on.e, E::Dot(..))
                    && !self.methods.borrow().contains(&Rc::as_ptr(x))
                {
                    Self::named(s, name, None);
                }
            }
            _ => {}
        }
    }

    fn give(&self, s: &mut Scan<'_, '_>, x: &X) {
        if s.fw == "slim" {
            return;
        }
        // An exception is an answer of its own.
        if last_of(x).ends_with("Exception") || matches!(x.e, E::Null) {
            return;
        }
        if let Some(a) = Self::answer(s, x, 0) {
            for status in a.statuses {
                s.answer(status, a.mime.as_deref(), a.schema.clone());
            }
            return;
        }
        if s.fw != "laravel" {
            return;
        }
        let schema = Self::value(s, x);
        let made = matches!(
            called(&s.origin(x)),
            Some((_, "create" | "firstOrCreate", ..))
        );
        if schema == text() {
            s.answer(200, Some(HTML), Some(schema));
        } else {
            s.answer(if made { 201 } else { 200 }, Some(JSON), Some(schema));
        }
    }

    fn body_of(&self, s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        Self::whole_body(s, x)
    }

    fn leaf(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        match &x.e {
            E::Name(parts, _) => {
                let [name] = &parts[..] else { return None };
                let map = matches!(
                    &**name,
                    "$_GET" | "$_COOKIE" | "$_POST" | "$_SERVER" | "$_ENV"
                );
                if map || self.args.as_ref() == Some(name) {
                    return Some(texts());
                }
                (&**name == BODY).then(|| json!({}))
            }
            E::Dot(Some(on), name, _) => {
                let own = BAGS.contains(&&**name) || matches!(on.e, E::Dot(..));
                (s.fw == "laravel" && is_request(s, on) && !own).then(|| self.input(name))
            }
            E::Call(f, _) => {
                self.methods.borrow_mut().insert(Rc::as_ptr(f));
                let (on, name, _, args) = called(x)?;
                // What is known about an uploaded file.
                match name {
                    "getClientOriginalName"
                    | "getClientFilename"
                    | "getClientMimeType"
                    | "getClientMediaType"
                    | "getClientOriginalExtension"
                    | "getMimeType"
                    | "hashName" => return Some(text()),
                    _ => {}
                }
                let Some(on) = on else {
                    if name == "json_decode" && Self::whole_body(s, x).is_some() {
                        self.only_json.set(true);
                        return Some(json!({}));
                    }
                    return match (name, key_of(args, s)) {
                        ("request", Some(key)) => Some(self.input(&key)),
                        _ => None,
                    };
                };
                let on = Rc::clone(on);
                // `$request->query->getInt('page')`
                let bag = match &on.e {
                    E::Dot(Some(b), bag, _) if BAGS.contains(&&**bag) && is_request(s, b) => {
                        Some(&**bag)
                    }
                    _ if last_of(&on) == "getPayload" => Some("payload"),
                    _ => None,
                };
                if let Some(bag) = bag {
                    let open = matches!(bag, "payload" | "attributes");
                    return match name {
                        "getInt" => Some(json!({"type": "integer"})),
                        "getBoolean" | "has" => Some(json!({"type": "boolean"})),
                        "getString" | "getAlpha" | "getAlnum" | "getDigits" => Some(text()),
                        "get" if bag == "files" => None,
                        "get" => Some(if open { json!({}) } else { text() }),
                        "all" => Some(if open { json!({}) } else { texts() }),
                        _ => None,
                    };
                }
                if is_request(s, &on) {
                    return self.asked(s, &on, name, args);
                }
                None
            }
            _ => None,
        }
    }

    fn passes(&self, f: &Func) -> bool {
        let about = |t: &Ty| {
            let t = t.inside(&["?"]);
            t.name.ends_with("Response")
                || t.name.ends_with("Request")
                || t.name.ends_with("RequestInterface")
                || t.name.ends_with("ResponseInterface")
        };
        f.params.iter().any(|p| about(&p.ty)) || f.ret.as_ref().is_some_and(about)
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, head: Option<&X>, pat: &Toks) -> Vec<String> {
        let on = |x: &X| matches!(last_of(x), "getMethod" | "method");
        let asks = pat.iter().any(|t| t.is("isMethod") || t.is("getMethod"));
        if !(head.is_some_and(on) || asks)
            || pat.iter().any(|t| t.is("!") || t.is("!==") || t.is("!="))
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for t in pat.iter().flat_map(|t| std::iter::once(t).chain(t.kids())) {
            if t.k == K::Str {
                out.extend(method_name(&t.s));
            }
        }
        out
    }
}

/// The login a middleware of Laravel asks for. `api` is what `auth` alone means
/// in this program.
pub(super) fn laravel_login(name: &str, bearer: bool) -> Option<Login> {
    let (word, arg) = name.split_once(':').unwrap_or((name, ""));
    Some(match word {
        "auth" | "Authenticate" => match arg.split(',').next().unwrap_or("") {
            "" | "web" if !bearer => Login::Unclear,
            _ => Login::Needs(vec![Scheme::Bearer]),
        },
        "auth.basic" | "AuthenticateWithBasicAuth" => Login::Needs(vec![Scheme::Basic]),
        "client" | "jwt.auth" | "jwt.verify" | "scopes" | "scope" | "ability" | "abilities" => {
            Login::Needs(vec![Scheme::Bearer])
        }
        "auth.session" | "guest" | "web" | "api" | "throttle" | "verified" | "can" | "signed"
        | "bindings" | "SubstituteBindings" => Login::No,
        _ => return None,
    })
}

/// A route that only redirects or shows a page.
pub(super) fn ready(what: &str, status: &V) -> Reply {
    match what {
        "redirect" => match status {
            V::Num(n) => reply(*n, HTML, text()),
            _ => reply(302, HTML, text()),
        },
        "permanentRedirect" => reply(301, HTML, text()),
        _ => reply(200, HTML, text()),
    }
}
