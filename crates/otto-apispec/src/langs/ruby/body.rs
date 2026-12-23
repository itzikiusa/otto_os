//! What the actions and blocks of Ruby handlers take and answer.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::{json, Value};

use super::lex::header;
use super::parse::{ask, block_of, labelled, plain, Ruby};
use super::schema::{camel, hash_of, singular};
use crate::langs::tokens::generic::method_name;
use crate::langs::tokens::lex::K;
use crate::langs::tokens::out::{
    binary, handed_back, mime_of_file, status_code, text, Login, Step, BYTES, FORM, HTML, JSON,
    MULTIPART, TEXT,
};
use crate::langs::tokens::scan::{Body, Scan};
use crate::langs::tokens::syn::{Arg, Func, Toks, Ty, E, X};
use crate::model::{self, Place, Request, Scheme};

pub(super) struct RubyBody<'r> {
    pub r: &'r Ruby,
    /// The parameters of the path.
    pub names: Vec<String>,
    /// What a block of Sinatra is called with: the parts of the path.
    pub args: Vec<Rc<str>>,
    /// Values are answered as JSON.
    pub json: bool,
    /// The type of the answer when the code does not say it.
    pub mime: Option<String>,
    /// Values of the request that were declared outside of the code.
    pub told: Vec<(String, Value)>,
    /// What a mounted API was given.
    pub config: Option<X>,
    /// `params` holds what a JSON body has, as in Rails.
    pub parsed: bool,
    /// The code reads the text of the body as JSON.
    pub only_json: Cell<bool>,
}

/// Where a value of the request comes from.
#[derive(Clone, Copy, PartialEq)]
enum From {
    Params,
    Json,
}

/// A text that may not have been sent.
fn maybe() -> Value {
    json!({"type": "string", "nullable": true})
}

/// Whether the methods of an operation send a body.
fn sends(s: &Scan<'_, '_>) -> bool {
    s.methods
        .iter()
        .any(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH"))
}

fn named(x: &X, name: &str) -> bool {
    ask(x).is_some_and(|(_, n, _)| n == name) || x.path().is_some_and(|p| p == name)
}

fn codes(s: &Scan<'_, '_>, x: &X) -> Vec<i64> {
    match &x.e {
        E::Str(name) => status_code(name)
            .or_else(|| plain_code(name))
            .into_iter()
            .collect(),
        E::Branch(_, arms) => arms
            .iter()
            .filter_map(|a| a.body.last())
            .flat_map(|x| codes(s, x))
            .collect(),
        _ => s.statuses(x),
    }
}

/// Names of statuses that only Rack uses.
fn plain_code(name: &str) -> Option<i64> {
    Some(match name {
        "unprocessable_entity" | "unprocessable_content" => 422,
        "success" => 200,
        "content_too_large" => 413,
        _ => return None,
    })
}

/// The status Rails answers an exception with.
fn raised(name: &str) -> Option<i64> {
    let last = name.rsplit('.').next().unwrap_or(name);
    Some(match last {
        "RecordNotFound" | "RoutingError" | "NotFound" => 404,
        "ParameterMissing" | "BadRequest" => 400,
        "RecordInvalid" | "RecordNotSaved" => 422,
        "InvalidAuthenticityToken" => 422,
        _ => return None,
    })
}

impl RubyBody<'_> {
    /// One value of the request by its name.
    fn param(&self, s: &mut Scan<'_, '_>, name: &str, schema: Value) {
        let of_path = s.fw == "sinatra" && matches!(name, "splat" | "captures");
        if of_path || self.names.iter().any(|n| n == name) {
            return;
        }
        if sends(s) {
            s.field(self.kind(), name, schema);
        } else {
            // The text of an address, unless the code makes something else of it.
            let open = schema.as_object().is_none_or(|m| m.is_empty())
                || model::is_unknown_schema(&schema);
            let schema = if open { text() } else { schema };
            s.param_as(Place::Query, name, schema, false);
        }
    }

    /// The type of the body `params` reads.
    fn kind(&self) -> &'static str {
        if self.parsed {
            JSON
        } else {
            FORM
        }
    }

    /// The keys that lead to a value of the request: `params[:boat][:name]`,
    /// `JSON.parse(request.body.read)['name']`, also through variables and helpers.
    fn way(s: &Scan<'_, '_>, x: &X, depth: u8) -> Option<(From, Vec<Step>)> {
        if depth > 10 {
            return None;
        }
        let x = s.origin(x);
        match &x.e {
            E::Index(base, args) => {
                let (from, mut way) = Self::way(s, base, depth + 1)?;
                way.push(s.step(args)?);
                return Some((from, way));
            }
            E::Bin(op, a, _) if matches!(&**op, "||" | "or") => return Self::way(s, a, depth + 1),
            E::Block(all) => return Self::way(s, all.last()?, depth + 1),
            _ => {}
        }
        let (on, name, args) = ask(&x)?;
        let keys = |s: &Scan<'_, '_>, args: &[Arg]| -> Vec<Step> {
            plain(args)
                .filter_map(|x| s.text(x))
                .map(Step::Key)
                .collect()
        };
        match (on, name) {
            (None, "params") => Some((From::Params, Vec::new())),
            (Some(on), "params" | "query_parameters" | "request_parameters" | "GET" | "POST")
                if named(on, "request") =>
            {
                Some((From::Params, Vec::new()))
            }
            (None, "declared") => Self::way(s, plain(args).next()?, depth + 1),
            (Some(on), "require" | "fetch") => {
                let (from, mut way) = Self::way(s, on, depth + 1)?;
                way.push(keys(s, args).into_iter().next()?);
                Some((from, way))
            }
            // `params.expect(boat: [:name])` gives the boat.
            (Some(on), "expect") => {
                let (from, mut way) = Self::way(s, on, depth + 1)?;
                let named = args
                    .iter()
                    .find_map(|a| a.label.as_ref())
                    .map(|l| Step::Key(l.to_string()));
                way.push(named.or_else(|| keys(s, args).into_iter().next())?);
                Some((from, way))
            }
            (Some(on), "dig") => {
                let (from, mut way) = Self::way(s, on, depth + 1)?;
                way.extend(keys(s, args));
                Some((from, way))
            }
            (Some(on), "parse" | "parse!" | "load" | "load_json")
                if x_is(on, "JSON") || x_is(on, "Oj") =>
            {
                let raw = plain(args).next().is_some_and(|x| is_body(&s.origin(x)));
                raw.then_some((From::Json, Vec::new()))
            }
            (
                Some(on),
                "permit"
                | "to_h"
                | "to_unsafe_h"
                | "symbolize_keys"
                | "deep_symbolize_keys"
                | "slice"
                | "except"
                | "with_indifferent_access"
                | "compact"
                | "presence"
                | "permit!"
                | "to_unsafe_hash",
            ) => Self::way(s, on, depth + 1),
            (None, _) => {
                let f = s.sink.own_function(&x, &s.l)?;
                Self::way(s, &handed_back(&f.body())?, depth + 1)
            }
            _ => None,
        }
    }

    /// Note a value of the request that is read. Gives false when it is all of it.
    fn read(&self, s: &mut Scan<'_, '_>, from: From, way: &[Step], schema: Value) -> bool {
        let [Step::Key(first), rest @ ..] = way else {
            return false;
        };
        if from == From::Json {
            let schema = if schema == text() { json!({}) } else { schema };
            self.only_json.set(true);
            s.inside(JSON, way, schema);
            return true;
        }
        let file = matches!(rest, [Step::Key(k)] if matches!(k.as_str(), "filename" | "tempfile" | "head"));
        if file && s.fw != "rails" {
            self.upload(s, first);
        } else if rest.is_empty() {
            self.param(s, first, schema);
        } else if sends(s) && !self.names.contains(first) {
            s.inside(self.kind(), way, schema);
        }
        true
    }

    fn upload(&self, s: &mut Scan<'_, '_>, name: &str) {
        if sends(s) && !self.names.iter().any(|n| n == name) {
            s.field(MULTIPART, name, binary());
        }
    }

    /// What is known about a value of the request.
    fn shown(&self, s: &Scan<'_, '_>, from: From, way: &[Step]) -> Value {
        let ([Step::Key(first), rest @ ..], From::Params) = (way, from) else {
            return json!({});
        };
        if let Some((_, of)) = self.told.iter().find(|(name, _)| name == first) {
            let mut of = of;
            for step in rest {
                let next = match step {
                    Step::Key(k) => of.get("properties").and_then(|p| p.get(k)),
                    _ => of.get("items"),
                };
                match next {
                    Some(next) => of = next,
                    // The name of an uploaded file.
                    None if *of == binary() => return text(),
                    None => return json!({}),
                }
            }
            return if model::is_unknown_schema(of) {
                json!({})
            } else {
                of.clone()
            };
        }
        if s.fw == "sinatra" && matches!(&**first, "splat" | "captures") {
            return json!({"type": "array", "items": text()});
        }
        let file = matches!(rest, [Step::Key(k)] if k == "filename");
        if file || self.names.contains(first) {
            text()
        } else if !sends(s) || !self.parsed {
            maybe()
        } else {
            json!({})
        }
    }

    /// Whether a value is a part of the request that only has texts.
    fn texts(s: &Scan<'_, '_>, x: &X) -> bool {
        let x = s.origin(x);
        if ["cookies", "env", "headers", "ENV", "session_id"]
            .iter()
            .any(|n| named(&x, n))
        {
            return true;
        }
        matches!(ask(&x), Some((Some(on), "signed" | "encrypted" | "permanent", _)) if named(on, "cookies"))
    }

    /// `permit(:title, tags: [], author: [:name])` as properties. The columns of
    /// a model of the same name give the types.
    fn permitted(s: &mut Scan<'_, '_>, args: &[Arg], model: &str) -> Vec<(String, Value)> {
        let mut out = Vec::new();
        for a in args {
            if a.label.as_deref() == Some("do") {
                continue;
            }
            if let Some(name) = &a.label {
                out.push((name.to_string(), Self::nested(s, name, &a.v)));
                continue;
            }
            match &a.v.e {
                E::Str(name) => {
                    let column = s
                        .sink
                        .p
                        .types
                        .contains_key(model)
                        .then(|| s.sink.type_of(&member(model, name), &s.l))
                        .flatten();
                    // Without a column it is any plain value.
                    let schema =
                        column.map_or_else(|| json!({}), |ty| s.sink.schema(&ty, s.l.file));
                    out.push((name.to_string(), schema));
                }
                E::Map(all) => {
                    for (k, v) in all {
                        if let Some(name) = s.text(k) {
                            let schema = Self::nested(s, &name, v);
                            out.push((name, schema));
                        }
                    }
                }
                E::List(all) => {
                    let inner: Vec<Arg> = all.iter().map(arg).collect();
                    out.extend(Self::permitted(s, &inner, model));
                }
                _ => {}
            }
        }
        out
    }

    fn nested(s: &mut Scan<'_, '_>, name: &str, x: &X) -> Value {
        let model = camel(&singular(name.trim_end_matches("_attributes")));
        match &x.e {
            E::List(all) if all.is_empty() => {
                json!({"type": "array", "items": model::unknown_schema()})
            }
            E::List(all) => {
                // `[[:name]]` says that it is a list of them.
                let (all, many) = match &all[0].e {
                    E::List(inner) => (inner, true),
                    _ => (all, singular(name) != name),
                };
                let inner: Vec<Arg> = all.iter().map(arg).collect();
                let props = Self::permitted(s, &inner, &model);
                let one = model::object_schema(props, Vec::new());
                if many {
                    json!({"type": "array", "items": one})
                } else {
                    one
                }
            }
            E::Map(all) if all.is_empty() => json!({"type": "object"}),
            _ => model::unknown_schema(),
        }
    }

    fn take_all(&self, s: &mut Scan<'_, '_>, props: Vec<(String, Value)>) {
        for (name, schema) in props {
            self.param(s, &name, schema);
        }
    }

    /// Gives whether something of the request was read.
    fn asks(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        // Any value a body in JSON can have; a form only has texts.
        let unknown = || if self.parsed { json!({}) } else { text() };
        if let E::Index(base, args) = &x.e {
            if let Some((from, way)) = Self::way(s, x, 0) {
                return self.read(s, from, &way, unknown());
            }
            let Some(key) = args.first().and_then(|a| s.text(&a.v)) else {
                return false;
            };
            return self.key(s, base, &key);
        }
        let Some((on, name, args)) = ask(x) else {
            return false;
        };
        let first = plain(args).next();
        let key = first.and_then(|x| s.text(x));
        let Some(on) = on else {
            match name {
                "authenticate_or_request_with_http_token" | "authenticate_with_http_token" => {
                    s.out.logins.push(Login::Needs(vec![Scheme::Bearer]));
                    if name.contains("request") {
                        s.answer(401, Some(TEXT), Some(text()));
                    }
                }
                "authenticate_or_request_with_http_basic" | "authenticate_with_http_basic" => {
                    s.out.logins.push(Login::Needs(vec![Scheme::Basic]));
                    if name.contains("request") {
                        s.answer(401, Some(HTML), Some(text()));
                    }
                }
                "Integer" | "Float" => {
                    let kind = if name == "Integer" {
                        "integer"
                    } else {
                        "number"
                    };
                    return first.is_some_and(|x| self.number(s, x, kind));
                }
                _ => return false,
            }
            return true;
        };
        match name {
            "permit" => {
                let Some((from, way)) = Self::way(s, on, 0) else {
                    return false;
                };
                let Some(Step::Key(outer)) = way.last() else {
                    let props = Self::permitted(s, args, "");
                    self.take_all(s, props);
                    return true;
                };
                let model = camel(&singular(outer));
                let props = Self::permitted(s, args, &model);
                self.read(s, from, &way, model::object_schema(props, Vec::new()));
            }
            "expect" if named(on, "params") => {
                let props = Self::permitted(s, args, "");
                self.take_all(s, props);
            }
            "require" | "fetch" | "dig" => {
                if let Some((from, way)) = Self::way(s, x, 0) {
                    return self.read(s, from, &way, unknown());
                }
                let Some(key) = key.filter(|_| name == "fetch") else {
                    return false;
                };
                return self.key(s, on, &key);
            }
            "key?" | "has_key?" | "include?" | "slice" | "values_at" => {
                let Some((from, way)) = Self::way(s, on, 0) else {
                    return false;
                };
                let all: Vec<String> = plain(args).filter_map(|x| s.text(x)).collect();
                for key in all {
                    let mut way = way.clone();
                    way.push(Step::Key(key));
                    self.read(s, from, &way, unknown());
                }
            }
            "to_i" => return self.number(s, on, "integer"),
            "to_f" | "to_d" => return self.number(s, on, "number"),
            // What only an uploaded file has.
            "original_filename" | "tempfile" | "content_type" => {
                let Some((From::Params, way)) = Self::way(s, on, 0) else {
                    return false;
                };
                let [Step::Key(name)] = &way[..] else {
                    return false;
                };
                self.upload(s, name);
            }
            "attach" => {
                let given = first.and_then(|x| Self::way(s, x, 0));
                let Some((From::Params, way)) = given else {
                    return false;
                };
                let [Step::Key(name)] = &way[..] else {
                    return false;
                };
                self.upload(s, name);
            }
            "get_header" => {
                let Some(key) = key else { return false };
                s.param(Place::Header, &heading(&key), None, false);
            }
            "parse" | "parse!" | "load" if x_is(on, "JSON") => {
                let raw = first.is_some_and(|x| is_body(&s.origin(x)));
                if raw {
                    self.only_json.set(true);
                }
                if raw && matches!(s.out.request, Request::None) {
                    s.take(JSON, model::unknown_schema());
                }
            }
            "raw_post" if named(on, "request") => {
                if matches!(s.out.request, Request::None) {
                    s.out.request = Request::Unknown;
                }
            }
            _ => return false,
        }
        true
    }

    /// `params[:page].to_i`: a number in the address.
    fn number(&self, s: &mut Scan<'_, '_>, x: &X, kind: &str) -> bool {
        let x = match &x.e {
            E::Other(all) if all.len() == 1 => &all[0],
            _ => x,
        };
        let Some((From::Params, way)) = Self::way(s, x, 0) else {
            return false;
        };
        if let ([Step::Key(name)], false) = (&way[..], sends(s)) {
            self.param(s, name, json!({"type": kind}));
        }
        true
    }

    /// `params[:page]`, `cookies[:id]`, `request.env['HTTP_X_KEY']`
    fn key(&self, s: &mut Scan<'_, '_>, base: &X, key: &str) -> bool {
        let from = s.origin(base);
        let signed = matches!(ask(&from), Some((Some(on), "signed" | "encrypted", _)) if named(on, "cookies"));
        if named(&from, "cookies") || signed {
            s.param(Place::Cookie, key, None, false);
        } else if named(&from, "env") {
            let Some(name) = key.strip_prefix("HTTP_") else {
                return false;
            };
            s.param(Place::Header, &header(name), None, false);
        } else if named(&from, "headers") {
            let on_response =
                ask(&from).is_some_and(|(on, ..)| on.is_some_and(|x| named(x, "response")));
            let of_request =
                ask(&from).is_some_and(|(on, ..)| on.is_some_and(|x| named(x, "request")));
            if on_response || !(of_request || s.fw == "grape") {
                return false;
            }
            s.param(Place::Header, &heading(key), None, false);
        } else {
            return false;
        }
        true
    }

    // ----- answers -----

    fn rails(&self, s: &mut Scan<'_, '_>, x: &X) {
        let Some((on, name, args)) = ask(x) else {
            return;
        };
        let status = |s: &Scan<'_, '_>, usual: i64| {
            let all = labelled(args, "status")
                .map(|x| codes(s, x))
                .unwrap_or_default();
            if all.is_empty() {
                vec![usual]
            } else {
                all
            }
        };
        let first = plain(args).next();
        match (on, name) {
            (None, "render") => {
                let all = status(s, 200);
                let (mime, schema) = self.rendered(s, args);
                for code in all {
                    s.answer(code, Some(&mime), Some(schema.clone()));
                }
            }
            (None, "head") => {
                let all = first.map(|x| codes(s, x)).unwrap_or_default();
                for code in all {
                    s.answer(code, None, None);
                }
            }
            (None, "redirect_to" | "redirect_back" | "redirect_back_or_to") => {
                for code in status(s, 302) {
                    s.answer(code, Some(HTML), Some(text()));
                }
            }
            (None, "send_data" | "send_file") => {
                let mime = labelled(args, "type")
                    .and_then(|x| s.text(x))
                    .map(|t| mime_of(&t));
                let named = labelled(args, "filename").and_then(|x| ending(s, x));
                let mime = mime.or(named).unwrap_or_else(|| BYTES.to_owned());
                s.answer(200, Some(&mime), Some(binary()));
            }
            (None, "raise") => {
                let thrown = first.and_then(|x| match ask(x) {
                    Some((Some(on), "new", _)) => on.path(),
                    _ => x.path(),
                });
                if let Some(code) = thrown.and_then(|n| raised(&n)) {
                    s.unclear(Some(code));
                }
            }
            (Some(_), "find") if first.is_some() && block_of(args).is_none() => {
                s.unclear(Some(404));
            }
            (Some(_), "find_by!" | "first!" | "last!" | "take!") => s.unclear(Some(404)),
            _ => {}
        }
    }

    fn rendered(&self, s: &mut Scan<'_, '_>, args: &[Arg]) -> (String, Value) {
        let said = labelled(args, "content_type")
            .and_then(|x| s.text(x))
            .map(|t| mime_of(&t));
        let typed = |usual: &str| said.clone().unwrap_or_else(|| usual.to_owned());
        if let Some(x) = labelled(args, "json").cloned() {
            let by = labelled(args, "serializer").or_else(|| labelled(args, "each_serializer"));
            if let Some(by) = by.and_then(|x| x.path()) {
                let one = s.sink.schema(&self.class(s, &by), s.l.file);
                let many = labelled(args, "each_serializer").is_some();
                return (
                    typed(JSON),
                    if many {
                        json!({"type": "array", "items": one})
                    } else {
                        one
                    },
                );
            }
            return (typed(JSON), self.value(s, &x));
        }
        for (label, mime) in [
            ("plain", TEXT),
            ("html", HTML),
            ("xml", "application/xml"),
            ("body", TEXT),
        ] {
            if labelled(args, label).is_some() {
                return (typed(mime), text());
            }
        }
        (typed(HTML), text())
    }

    /// The class a name stands for here, with everything around it.
    fn class(&self, s: &Scan<'_, '_>, name: &str) -> Ty {
        let around = s.owner.as_deref().unwrap_or("");
        let full = self.r.class(name, around).map_or(name, |c| c.name.as_str());
        Ty::new(full, Vec::new())
    }

    /// A value put through an entity.
    fn entity(&self, s: &mut Scan<'_, '_>, entity: &str, value: &X) -> Value {
        let one = s.sink.schema(&self.class(s, entity), s.l.file);
        let of = self.value(s, value);
        let many = of["type"] == "array"
            || s.ty(value).is_some_and(|t| t.is(&["[]"]))
            || model::is_unknown_schema(&of) && value.path().is_some_and(|p| singular(&p) != p);
        if many {
            json!({"type": "array", "items": one})
        } else {
            one
        }
    }

    /// The schema of a value, without what turns it into JSON.
    fn value(&self, s: &mut Scan<'_, '_>, x: &X) -> Value {
        let from = s.origin(x);
        match ask(&from) {
            Some((Some(on), "represent", args)) => match (on.path(), plain(args).next().cloned()) {
                (Some(entity), Some(x)) => self.entity(s, &entity, &x),
                _ => s.schema(x),
            },
            Some((None, "json", args)) if s.fw == "sinatra" => match given(args, x.line) {
                Some(x) => self.value(s, &x),
                None => s.schema(x),
            },
            Some((Some(on), "to_json" | "as_json" | "to_h" | "attributes", args)) => {
                let on = Rc::clone(on);
                if args.is_empty() {
                    self.value(s, &on)
                } else {
                    model::unknown_schema()
                }
            }
            Some((Some(on), "generate" | "dump", args)) if x_is(on, "JSON") => {
                match given(args, x.line) {
                    Some(x) => self.value(s, &x),
                    None => model::unknown_schema(),
                }
            }
            _ => s.schema(x),
        }
    }

    /// A call that decides about the answer of a Sinatra or Grape route.
    fn step(&self, s: &mut Scan<'_, '_>, x: &X) {
        let Some((None, name, args)) = ask(x) else {
            return;
        };
        let first = plain(args).next().cloned();
        match name {
            "status" => {
                let all = first.map(|x| codes(s, &x)).unwrap_or_default();
                s.set_status(&all);
            }
            "content_type" => {
                let mime = first.and_then(|x| s.text(&x)).map(|t| mime_of(&t));
                if let Some(mime) = mime {
                    s.set_mime(&mime);
                }
            }
            "halt" | "error" | "not_found"
                if name == "halt" || (s.fw == "sinatra" && first.is_some()) =>
            {
                let mut code = if name == "not_found" {
                    vec![404]
                } else {
                    Vec::new()
                };
                let mut body = None;
                let mut mime = s.drafts.iter().find_map(|d| d.mime.clone());
                for x in plain(args) {
                    match &x.e {
                        E::Num(_) => code = codes(s, x),
                        E::Map(_) => mime = typed_as(s, x).or(mime),
                        _ => {
                            if matches!(ask(x), Some((None, "json", _))) {
                                mime = Some(JSON.to_owned());
                            }
                            body = Some(Rc::clone(x));
                        }
                    }
                }
                let code = code.first().copied().unwrap_or(200);
                let schema = body.map(|x| self.value(s, &x));
                let mime = mime.unwrap_or_else(|| HTML.to_owned());
                let mime = schema.is_some().then_some(mime);
                s.answer(code, mime.as_deref(), schema);
            }
            "error!" => {
                let code = args.get(1).map(|a| codes(s, &a.v)).unwrap_or_default();
                let schema = match first.as_ref().map(|x| &x.e) {
                    Some(E::Map(_)) => first.map(|x| self.value(s, &x)),
                    _ => {
                        Some(json!({"type": "object", "properties": {"error": {"type": "string"}}}))
                    }
                };
                for code in if code.is_empty() { vec![500] } else { code } {
                    s.answer(code, Some(JSON), schema.clone());
                }
            }
            "redirect" => {
                let kept = matches!(
                    labelled(args, "permanent").map(|x| &x.e),
                    Some(E::Bool(true))
                );
                let code = plain(args).nth(1).map(|x| codes(s, x)).unwrap_or_default();
                let usual = match (kept, s.fw, s.methods.first().map(String::as_str)) {
                    (true, ..) => 301,
                    (_, "grape", Some("GET" | "HEAD")) => 302,
                    // The next request is a GET.
                    (_, "grape", Some(_)) => 303,
                    _ => 302,
                };
                let set = s
                    .drafts
                    .iter()
                    .find_map(|d| d.mime.clone())
                    .filter(|_| s.fw == "sinatra");
                let mime =
                    set.unwrap_or_else(|| if s.fw == "grape" { TEXT } else { HTML }.to_owned());
                let code = code.first().copied().unwrap_or(usual);
                if s.fw == "grape" {
                    // It says what to answer and goes on.
                    s.set_status(&[code]);
                    s.set_mime(&mime);
                    s.set_schema(text());
                } else {
                    s.answer(code, Some(&mime), Some(text()));
                }
            }
            "send_file" | "stream" | "sendfile" => {
                let mime = labelled(args, "type")
                    .and_then(|x| s.text(x))
                    .map(|t| mime_of(&t));
                let mime = mime.or_else(|| first.and_then(|x| ending(s, &x)));
                s.answer(200, Some(mime.as_deref().unwrap_or(BYTES)), Some(binary()));
            }
            "present" => {
                let Some(value) = first else { return };
                let mut schema = match labelled(args, "with").and_then(|x| x.path()) {
                    Some(entity) => self.entity(s, &entity, &value),
                    None => self.value(s, &value),
                };
                // `present :user, user, with: Entity`
                if let (E::Str(key), Some(v)) = (&value.e, plain(args).nth(1).cloned()) {
                    if labelled(args, "with").is_none() {
                        schema = self.value(s, &v);
                    }
                    schema = model::object_schema(
                        vec![(key.to_string(), schema)],
                        vec![key.to_string()],
                    );
                }
                s.set_schema(schema);
                s.set_mime(JSON);
                self.usual(s, true);
            }
            "body" if matches!(first.as_ref().map(|x| &x.e), Some(E::Bool(false))) => {
                s.set_status(&[204]);
            }
            "body" => {
                if let Some(x) = first {
                    let schema = self.value(s, &x);
                    s.set_schema(schema);
                }
            }
            _ => {}
        }
    }

    /// The status Grape answers with when none is set.
    fn usual(&self, s: &mut Scan<'_, '_>, body: bool) {
        let code = match s.methods.first().map(String::as_str) {
            Some("POST") => 201,
            Some("DELETE") if !body => 204,
            _ => 200,
        };
        if s.fw == "grape" {
            for d in s
                .drafts
                .iter_mut()
                .filter(|d| d.status.is_none() && !d.sent)
            {
                d.status = Some(code);
            }
        }
    }
}

/// The type of the content in a map of headers.
fn typed_as(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    let E::Map(all) = &x.e else { return None };
    let typed = |k: &X| {
        s.text(k)
            .is_some_and(|k| k.eq_ignore_ascii_case("content-type"))
    };
    let (_, v) = all.iter().find(|(k, _)| typed(k))?;
    s.text(v).map(|v| mime_of(&v))
}

/// What a helper such as `json` was called with: a value, or a hash without braces.
fn given(args: &[Arg], line: u32) -> Option<X> {
    plain(args).next().cloned().or_else(|| hash_of(args, line))
}

/// The type of a file by the end of its name: `File.join(__dir__, 'a.pdf')`.
fn ending(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    let x = s.origin(x);
    let last = match ask(&x) {
        Some((Some(_), "join" | "new" | "open" | "expand_path", args)) => {
            plain(args).last().cloned()?
        }
        _ => x,
    };
    let name = match &last.e {
        E::Cat(all) => s.text(all.last()?)?,
        _ => s.text(&last)?,
    };
    mime_of_file(&name).map(str::to_owned)
}

fn arg(x: &X) -> Arg {
    Arg {
        label: None,
        v: Rc::clone(x),
    }
}

/// `Post.new.title`, to ask for the type of a column.
fn member(model: &str, name: &str) -> X {
    let mk = |e: E| Rc::new(crate::langs::tokens::syn::Ex { e, line: 0 });
    let class = mk(E::Name(vec![Rc::from(model)], Vec::new()));
    let one = mk(E::Dot(Some(class), Rc::from("new"), Vec::new()));
    mk(E::Dot(Some(one), Rc::from(name), Vec::new()))
}

fn x_is(x: &X, name: &str) -> bool {
    x.path().is_some_and(|p| p == name)
}

/// `request.body.read`, `request.raw_post`, `request.body`
fn is_body(x: &X) -> bool {
    match ask(x) {
        Some((Some(on), "read" | "string" | "to_s", _)) => is_body(on),
        Some((Some(on), "body" | "raw_post", _)) => named(on, "request"),
        _ => false,
    }
}

/// A header as people write it.
fn heading(name: &str) -> String {
    match name.strip_prefix("HTTP_") {
        Some(rest) => header(rest),
        None => name.to_owned(),
    }
}

pub(super) fn mime_of(name: &str) -> String {
    match name {
        "json" => JSON,
        "html" => HTML,
        "txt" | "text" | "plain" => TEXT,
        "xml" => "application/xml",
        "js" => "text/javascript",
        "css" => "text/css",
        "csv" => "text/csv",
        "multipart" => MULTIPART,
        "binary" => BYTES,
        other => other.split(';').next().unwrap_or(other).trim(),
    }
    .to_owned()
}

/// Texts Rails and Rack know about a request.
const ABOUT: &[&str] = &[
    "request_method",
    "method",
    "path",
    "fullpath",
    "url",
    "original_url",
    "ip",
    "remote_ip",
    "host",
    "user_agent",
    "content_type",
    "media_type",
    "scheme",
    "path_info",
    "query_string",
    "raw_post",
    "referer",
    "referrer",
    "protocol",
    "subdomain",
    "domain",
    "request_id",
    "uuid",
    "base_url",
];

impl Body for RubyBody<'_> {
    fn leaf(&self, s: &mut Scan<'_, '_>, x: &X) -> Option<Value> {
        if let E::Name(parts, _) = &x.e {
            let [name] = &parts[..] else { return None };
            let set = s.l.vars.get(name).is_some_and(|(_, v)| v.is_some());
            if self.args.contains(name) && !set {
                return Some(text());
            }
        }
        if let Some((from, way)) = Self::way(s, x, 0) {
            // Everything that was declared.
            if let (Some((None, "declared", _)), true) = (ask(x), way.is_empty()) {
                let names = self.told.iter().map(|(n, _)| n.clone()).collect();
                return Some(model::object_schema(self.told.clone(), names));
            }
            return Some(self.shown(s, from, &way));
        }
        if let E::Index(base, args) = &x.e {
            if matches!(ask(base), Some((None, "configuration", _))) {
                let key = args.first().and_then(|a| s.text(&a.v))?;
                let E::Map(all) = &self.config.as_ref()?.e else {
                    return None;
                };
                let v = all
                    .iter()
                    .find(|(k, _)| s.text(k).as_ref() == Some(&key))
                    .map(|(_, v)| v)?;
                return Some(s.schema(v));
            }
            return Self::texts(s, base).then(maybe);
        }
        let (on, name, _) = ask(x)?;
        match on {
            Some(on) if named(on, "request") && ABOUT.contains(&name) => Some(text()),
            Some(on) if name == "fetch" && Self::texts(s, on) => Some(text()),
            Some(on) if matches!(name, "original_filename" | "content_type") => {
                Self::way(s, on, 0).map(|_| text())
            }
            Some(_) if is_body(x) && name != "body" => Some(text()),
            None if matches!(name, "action_name" | "controller_name" | "controller_path") => {
                Some(text())
            }
            _ => None,
        }
    }

    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        if self.asks(s, x) {
            return;
        }
        if s.fw == "rails" {
            self.rails(s, x);
        } else {
            self.step(s, x);
        }
    }

    fn give(&self, s: &mut Scan<'_, '_>, x: &X) {
        // `[200, { 'content-type' => 'text/plain' }, ['ok']]`
        let triple =
            matches!(&x.e, E::List(all) if all.len() == 3 && matches!(all[1].e, E::Map(_)));
        if s.fw == "rails" && !triple {
            return;
        }
        let decided = |name: &str| {
            matches!(
                name,
                "halt"
                    | "error!"
                    | "redirect"
                    | "send_file"
                    | "present"
                    | "stream"
                    | "raise"
                    | "status"
                    | "content_type"
                    | "body"
            )
        };
        if let Some((None, name, args)) = ask(x) {
            if decided(name) {
                self.usual(s, name != "status");
                return;
            }
            let first = given(args, x.line);
            match (name, first) {
                ("json" | "jbuilder", Some(x)) => {
                    let schema = self.value(s, &x);
                    s.set_mime(JSON);
                    s.set_schema(schema);
                    return;
                }
                ("erb" | "haml" | "slim" | "markdown" | "liquid" | "builder", _) => {
                    s.set_mime(HTML);
                    s.set_schema(text());
                    return;
                }
                _ => {}
            }
        }
        // `[201, {}, 'body']`
        if let (E::List(all), true) = (&x.e, triple || s.fw == "sinatra") {
            if let Some(E::Num(code)) = all.first().map(|x| &x.e) {
                s.set_status(&[*code]);
                if let Some(mime) = all.get(1).and_then(|x| typed_as(s, x)) {
                    s.set_mime(&mime);
                }
                if let Some(x) = all.last().filter(|_| all.len() > 1).cloned() {
                    // Rack wants the parts of the body in a list.
                    let x = match &x.e {
                        E::List(parts) if parts.len() == 1 => Rc::clone(&parts[0]),
                        _ => x,
                    };
                    let schema = self.value(s, &x);
                    s.set_schema(schema);
                    self.typed(s);
                }
                return;
            }
        }
        if matches!(x.e, E::Null) {
            self.usual(s, false);
            return;
        }
        if s.fw == "sinatra" && matches!(x.e, E::Num(_)) {
            let all = s.statuses(x);
            s.set_status(&all);
            return;
        }
        let schema = self.value(s, x);
        s.set_schema(schema);
        self.typed(s);
        self.usual(s, true);
    }

    fn passes(&self, f: &Func) -> bool {
        !f.src.is_empty()
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, head: Option<&X>, pat: &Toks) -> Vec<String> {
        let on = head.is_some_and(|x| named(x, "request_method"));
        let mut out = Vec::new();
        for t in pat.iter() {
            // `if request.post?`
            let asked = t.s.strip_suffix('?').filter(|_| t.k == K::Id);
            let said = if on && t.k == K::Str {
                Some(&*t.s)
            } else {
                asked
            };
            out.extend(said.and_then(method_name));
        }
        if pat
            .iter()
            .any(|t| t.is("!") || t.is("unless") || t.is("!="))
        {
            out.clear();
        }
        out
    }
}

impl RubyBody<'_> {
    /// The type of the content where nothing was said about it.
    fn typed(&self, s: &mut Scan<'_, '_>) {
        let usual = self
            .mime
            .as_deref()
            .unwrap_or(if self.json { JSON } else { HTML });
        for d in s.drafts.iter_mut().filter(|d| d.mime.is_none() && !d.sent) {
            d.mime = Some(usual.to_owned());
        }
    }
}
