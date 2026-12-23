//! What the bodies of C++ handlers take and answer.
//!
//! The frameworks name their calls differently enough for one table to serve
//! them all; where a name means different things, the framework decides.

use std::rc::Rc;

use serde_json::{json, Value};

use super::host::values;
use crate::langs::tokens::lex::{lex_part, Dialect};
use crate::langs::tokens::out::{
    binary, mime_of_file, text, Basic, Step, BYTES, FORM, HTML, JSON, MULTIPART, TEXT,
};
use crate::langs::tokens::parse::expr;
use crate::langs::tokens::scan::{called, literal_json, Body, Scan, BODY};
use crate::langs::tokens::syn::{walk_all, Arg, Ex, Func, Toks, Ty, E, X};
use crate::model::{self, Place, Request};

/// Types a function has among its parameters when it works on a request.
const CARRIERS: &[&str] = &[
    "request",
    "response",
    "Request",
    "Response",
    "HttpRequest",
    "HttpResponse",
    "HttpRequestPtr",
    "HttpResponsePtr",
    "HTTPServerRequest",
    "HTTPServerResponse",
    "http_request",
    "http_response",
    "ResponseWriter",
    "request_handle_t",
    "OutgoingResponse",
    "IncomingRequest",
];

#[derive(Default)]
pub(super) struct CppBody {
    /// The parameters of the path.
    pub names: Vec<String>,
    /// Whether the handler gives back a JSON value.
    pub json: bool,
    /// Whether arguments come from a form in the body.
    pub form: bool,
}

/// Whether a part of a form is a file: its name is asked for, or its content is
/// only measured.
fn uploaded(s: &Scan<'_, '_>, key: &str) -> bool {
    let from = |x: &X| {
        let x = s.origin(x);
        called(&x).is_some_and(|(_, name, _, args)| {
            name == "GetFormDataArg"
                && args.first().and_then(|a| s.text(&a.v)).as_deref() == Some(key)
        })
    };
    let mut named = false;
    let (mut used, mut measured) = (0, 0);
    walk_all(&s.code(), &mut |x| {
        let E::Dot(Some(on), name, _) = &x.e else {
            return;
        };
        match &**name {
            "filename" | "content_type" => named |= from(on),
            "value" if from(on) => used += 1,
            "size" | "length" | "empty" => {
                if let E::Dot(Some(inner), what, _) = &on.e {
                    measured += usize::from(&**what == "value" && from(inner));
                }
            }
            _ => {}
        }
    });
    named || (used > 0 && used == measured)
}

pub(super) fn carries(ty: &Ty) -> bool {
    ty.find(CARRIERS).is_some()
}

/// The last name of an expression, whatever stands in front of it.
fn last_of(x: &X) -> String {
    let named = match &x.e {
        E::Call(f, _) => f,
        _ => x,
    };
    match &named.e {
        E::Dot(_, name, _) => name.to_string(),
        E::Name(parts, _) => parts.last().map(ToString::to_string).unwrap_or_default(),
        _ => String::new(),
    }
}

/// `CT_TEXT_HTML`, `kApplicationJson` and written types as a media type.
fn mime_of(s: &Scan<'_, '_>, x: &X) -> Option<String> {
    if let Some(t) = s.text(x) {
        let plain = t
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return plain.contains('/').then_some(plain);
    }
    // `MIME(Application, Json)`
    if let Some((_, "MIME", _, args)) = called(x) {
        let words: Vec<String> = args.iter().filter_map(|a| a.v.path()).collect();
        return (words.len() >= 2).then(|| words[..2].join("/").to_ascii_lowercase());
    }
    let name = last_of(x);
    let lower = name.to_ascii_lowercase().replace('_', "");
    let known = [
        ("json", JSON),
        ("texthtml", HTML),
        ("textplain", TEXT),
        ("texthtmlutf8", HTML),
        ("textxml", "text/xml"),
        ("applicationxml", "application/xml"),
        ("textcss", "text/css"),
        ("textcsv", "text/csv"),
        ("octetstream", BYTES),
        ("imagepng", "image/png"),
        ("imagejpg", "image/jpeg"),
        ("imagejpeg", "image/jpeg"),
        ("applicationpdf", "application/pdf"),
        ("applicationxform", FORM),
    ];
    known
        .iter()
        .find(|(word, _)| lower.contains(word))
        .map(|(_, mime)| (*mime).to_owned())
}

/// The type a JSON value is read as.
pub(super) fn read_as(name: &str, gens: &[Ty]) -> Option<Ty> {
    let of = match name {
        "asString" | "s" | "get_string" | "as_string" | "GetString" => "string",
        "asInt" | "i" | "GetInt" | "as_integer" | "asUInt" | "u" | "GetUint" => "int",
        "asInt64" | "asUInt64" | "GetInt64" | "asLargestInt" => "long",
        "asDouble" | "d" | "asFloat" | "GetDouble" | "as_double" => "double",
        "asBool" | "b" | "GetBool" | "as_bool" => "bool",
        "get" | "As" | "as" | "getValue" | "optValue" | "convert" | "extract" | "get_ptr"
        | "getOptional" => {
            return gens.first().cloned();
        }
        _ => return None,
    };
    Some(Ty::new(of, Vec::new()))
}

/// Whether an expression reads the body of the request as it came.
fn raw_body(x: &X) -> bool {
    let mut found = false;
    crate::langs::tokens::syn::walk(x, &mut |x| {
        found |= match &x.e {
            E::Dot(Some(on), name, _) => {
                let on = on.path().unwrap_or_default().to_ascii_lowercase();
                let on = on.rsplit('.').next().unwrap_or("");
                let request = on.starts_with("req") || on == "r" || on.starts_with("http_req");
                (&**name == "body"
                    || &**name == "getBody"
                    || &**name == "bodyView"
                    || &**name == "RequestBody"
                    || &**name == "stream"
                    || &**name == "extract_string")
                    && (request || &**name == "RequestBody")
            }
            _ => false,
        };
    });
    found
}

impl CppBody {
    fn is_path(&self, name: &str) -> bool {
        self.names.iter().any(|n| n == name)
    }

    fn asked(&self, s: &mut Scan<'_, '_>, name: &str, ty: Option<&Ty>, required: bool) {
        // The fields of a form are asked for like those of the query.
        let sent = !s.methods.is_empty()
            && s.methods
                .iter()
                .all(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH"));
        let form = s.fw == "cpp-httplib" || self.form;
        if form && sent && !self.is_path(name) {
            s.field(FORM, name, text());
            return;
        }
        let place = if self.is_path(name) {
            Place::Path
        } else {
            Place::Query
        };
        s.param(place, name, ty, required);
    }

    /// The schema of a JSON value however it is put together.
    pub(super) fn json(&self, s: &mut Scan<'_, '_>, x: &X) -> Value {
        self.json_at(s, x, 0)
    }

    fn json_at(&self, s: &mut Scan<'_, '_>, x: &X, depth: u32) -> Value {
        if depth > 10 {
            return model::unknown_schema();
        }
        if let Some(schema) = s.text(x).as_deref().and_then(literal_json) {
            return schema;
        }
        match &x.e {
            E::List(items) => self.pairs(s, items, depth),
            E::Make(ty, fields) => {
                let items: Vec<X> = fields.iter().map(|(_, v)| Rc::clone(v)).collect();
                let schema = ty.as_ref().map(|t| self.of_type(s, t, depth));
                if let Some(schema) = schema.filter(|s| !open(s)) {
                    return schema;
                }
                let list = |t: &Ty| matches!(s.sink.basic(t, s.l.file), Basic::List(_));
                if ty.as_ref().is_some_and(list) {
                    return self.list(s, &items, depth);
                }
                self.pairs(s, &items, depth)
            }
            E::Dot(Some(base), field, _) => {
                let schema = s.schema(x);
                if !model::is_unknown_schema(&schema) {
                    return schema;
                }
                let on = self.json_at(s, base, depth + 1);
                held(&on, &Step::Key(field.to_string()))
            }
            E::Index(base, args) => {
                let schema = s.schema(x);
                if !model::is_unknown_schema(&schema) {
                    return schema;
                }
                if let Some(schema) = self.echo(s, x) {
                    return schema;
                }
                let Some(step) = s.step(args) else {
                    return schema;
                };
                let on = self.json_at(s, base, depth + 1);
                held(&on, &step)
            }
            E::Branch(_, arms) => {
                let all = arms
                    .iter()
                    .filter_map(|a| a.body.last())
                    .map(|x| self.json_at(s, x, depth + 1))
                    .collect();
                model::any_of(all)
            }
            E::Name(parts, _) if parts.len() == 1 => {
                if let Some(schema) = s.written(&parts[0]) {
                    return schema;
                }
                if let Some(schema) = s.l.given.get(&parts[0]) {
                    return schema.clone();
                }
                let from = s.origin(x);
                if Rc::ptr_eq(&from, x) {
                    return s.schema(x);
                }
                let known = s.ty(x).map(|t| s.sink.schema(&t, s.l.file));
                match known {
                    Some(schema) if !model::is_unknown_schema(&schema) => schema,
                    _ => self.json_at(s, &from, depth + 1),
                }
            }
            E::Call(f, args) => {
                let name = last_of(x);
                match &f.e {
                    E::Dot(Some(base), ..)
                        if args.is_empty()
                            && matches!(
                                &*name,
                                "dump"
                                    | "toStyledString"
                                    | "serialize"
                                    | "str"
                                    | "c_str"
                                    | "get"
                                    | "ExtractValue"
                                    | "to_string"
                            ) =>
                    {
                        return self.json_at(s, base, depth + 1);
                    }
                    _ => {}
                }
                if matches!(&*name, "to_string" | "string") {
                    // Of a number it is text, of a JSON value that value written out.
                    let of = args.first().map(|a| self.json_at(s, &a.v, depth + 1));
                    return of
                        .filter(|v| v.get("properties").is_some() || v.get("items").is_some())
                        .unwrap_or_else(text);
                }
                if matches!(
                    &*name,
                    "mmm"
                        | "make_metamap"
                        | "url_parameters"
                        | "get_parameters"
                        | "post_parameters"
                ) {
                    let all = self.symbols(s, args);
                    if !all.is_empty() {
                        return object(all);
                    }
                    if let [one] = &args[..] {
                        return self.json_at(s, &one.v, depth + 1);
                    }
                }
                if name == "boolean" && args.len() == 1 {
                    return json!({"type": "boolean"});
                }
                if let Some(ty) = s.ty(x).filter(|t| !s.sink.vague(t, s.l.file)) {
                    let schema = s.sink.schema(&ty, s.l.file);
                    if !model::is_unknown_schema(&schema) {
                        return schema;
                    }
                }
                if let Some(schema) = self.echo(s, x) {
                    return schema;
                }
                let holds = matches!(
                    &*name,
                    "json"
                        | "wvalue"
                        | "Value"
                        | "value"
                        | "object"
                        | "array"
                        | "move"
                        | "serialize"
                        | "writeString"
                        | "write"
                        | "dump"
                        | "ToString"
                        | "ToStableString"
                        | "json_encode"
                        | "stringify"
                        | "MakeObject"
                        | "to_json"
                        | "number"
                        | "forward"
                        | "make_optional"
                );
                let list = name == "MakeArray" || name == "array";
                if name == "MakeObject" {
                    let all: Vec<X> = values(args);
                    let pairs: Vec<X> = all
                        .chunks(2)
                        .filter(|c| c.len() == 2)
                        .map(|c| {
                            Rc::new(Ex {
                                e: E::List(c.to_vec()),
                                line: x.line,
                            })
                        })
                        .collect();
                    return self.pairs(s, &pairs, depth);
                }
                if let Some(target) = s.target(x) {
                    let known = s.sink.value_schema(x, &s.l);
                    if !model::is_unknown_schema(&known) {
                        return known;
                    }
                    return s.returned(&target, args, &|s, x| self.json_at(s, x, depth + 1));
                }
                if holds {
                    if let Some(arg) = args.last() {
                        let of = self.json_at(s, &arg.v, depth + 1);
                        let whole = of.get("type").and_then(Value::as_str) == Some("array");
                        if list && !whole {
                            return json!({"type": "array", "items": of});
                        }
                        return of;
                    }
                }
                s.schema(x)
            }
            _ => s.schema(x),
        }
    }

    /// A value of the request's body that is passed on as it came: whatever was
    /// sent.
    fn echo(&self, s: &Scan<'_, '_>, x: &X) -> Option<Value> {
        self.way_into(s, x, 0)?;
        Some(sent_as(&last_of(x)).unwrap_or_else(|| json!({})))
    }

    /// The schema of a type, which may be that of an expression.
    fn of_type(&self, s: &mut Scan<'_, '_>, ty: &Ty, depth: u32) -> Value {
        if ty.is(&["decltype"]) && depth < 10 {
            let toks = lex_part(Dialect::Cpp, &ty.path, 1);
            let x = expr(Dialect::Cpp, s.l.file, &toks);
            return self.json_at(s, &x, depth + 1);
        }
        match s.sink.basic(ty, s.l.file) {
            Basic::List(of) if s.sink.vague(&of, s.l.file) => {
                let items = self.of_type(s, &of, depth + 1);
                json!({"type": "array", "items": items})
            }
            _ => s.sink.schema(ty, s.l.file),
        }
    }

    /// `{{"a", 1}, {"b", x}}` is an object, any other list an array.
    fn pairs(&self, s: &mut Scan<'_, '_>, items: &[X], depth: u32) -> Value {
        let parts = |x: &X| match &x.e {
            E::List(v) => Some(v.clone()),
            E::Make(_, f) => Some(f.iter().map(|(_, v)| Rc::clone(v)).collect()),
            _ => None,
        };
        let mut props = Vec::new();
        for item in items {
            let Some([key, value]) = parts(item).and_then(|p| <[X; 2]>::try_from(p).ok()) else {
                break;
            };
            let Some(key) = s.text(&key) else { break };
            props.push((key, self.json_at(s, &value, depth + 1)));
        }
        if !items.is_empty() && props.len() == items.len() {
            let names = props.iter().map(|(n, _)| n.clone()).collect();
            return model::object_schema(props, names);
        }
        if let [one] = items {
            return self.json_at(s, one, depth + 1);
        }
        self.list(s, items, depth)
    }

    fn list(&self, s: &mut Scan<'_, '_>, items: &[X], depth: u32) -> Value {
        let all = items
            .iter()
            .take(5)
            .map(|i| self.json_at(s, i, depth + 1))
            .collect();
        json!({"type": "array", "items": model::any_of(all)})
    }

    /// A body that is written: JSON by its content, else text.
    fn written(&self, s: &mut Scan<'_, '_>, x: &X, mime: Option<&str>) -> Value {
        let schema = self.json(s, x);
        let object = schema.get("type").and_then(Value::as_str) != Some("string");
        match mime {
            Some(JSON) if object => schema,
            Some(JSON) => model::unknown_schema(),
            Some(m) if m.starts_with("image/") || m == BYTES || m == "application/pdf" => binary(),
            Some(_) => text(),
            None if object && !model::is_unknown_schema(&schema) => schema,
            None => text(),
        }
    }

    /// Parameters of Lithium: `s::id = int(), s::name = std::optional<X>()`.
    fn symbols(&self, s: &mut Scan<'_, '_>, args: &[Arg]) -> Vec<(String, Value, bool)> {
        let mut out = Vec::new();
        for a in args {
            let E::Assign(to, v) = &a.v.e else { continue };
            let name = last_of(to);
            let ty = match &v.e {
                E::Call(f, _) if s.target(v).is_none() => match &f.e {
                    E::Name(parts, gens) => parts.last().map(|n| Ty::new(n, gens.clone())),
                    _ => None,
                },
                E::Make(ty, _) => ty.clone(),
                _ => None,
            };
            let ty = ty.filter(|t| !matches!(s.sink.basic(t, s.l.file), Basic::Unknown));
            let optional = ty.as_ref().is_some_and(|t| t.is(&["optional"]));
            let schema = match ty {
                Some(ty) => self.of_type(s, &ty, 1),
                None => self.json(s, v),
            };
            out.push((name, schema, !optional));
        }
        out
    }

    /// What is asked of the request.
    fn asks(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, gens, args)) = called(x) else {
            return false;
        };
        let who = on.map(last_of).unwrap_or_default();
        let key = args.first().and_then(|a| s.text(&a.v));
        let list = |ty: &str| Ty::new("vector", vec![Ty::new(ty, Vec::new())]);
        match (name, &key) {
            ("get" | "pop", Some(k)) if who == "url_params" => self.asked(s, k, None, false),
            ("get_list", Some(k)) if who == "url_params" => {
                self.asked(s, k, Some(&list("string")), false);
            }
            ("get" | "get_list" | "has" | "find" | "at", Some(k)) if self.is_form(s, on) => {
                s.field(FORM, k, text());
            }
            // `request.headers().tryGet<Http::Header::Authorization>()`
            ("get" | "tryGet" | "has", None)
                if gens.first().is_some_and(|t| t.path.contains("Header")) =>
            {
                let name = dashed(&gens[0].name);
                s.param(Place::Header, &name, None, false);
            }
            // `headers().find(header_names::user_agent)`
            ("find" | "has" | "match", None) if who == "headers" => {
                let named = args.first().and_then(|a| a.v.path()).unwrap_or_default();
                if named.contains("header_names") {
                    let name = named.rsplit('.').next().unwrap_or("").replace('_', "-");
                    s.param(Place::Header, &name, None, false);
                }
            }
            ("extract_string" | "extract_utf8string", _) => s.take(TEXT, text()),
            (
                "getParameter"
                | "getQueryParameter"
                | "getOptionalParameter"
                | "GetArg"
                | "get_param_value"
                | "get_query_parameter"
                | "HasArg"
                | "has_param",
                Some(k),
            ) => self.asked(s, k, gens.first(), false),
            ("GetArgVector" | "get_param_values", Some(k)) => {
                self.asked(s, k, Some(&list("string")), false);
            }
            ("GetPathArg" | "getPathVariable" | "get_path_parameter", Some(k)) => {
                s.param(Place::Path, k, None, true)
            }
            ("at", Some(k)) if who == "path_params" => s.param(Place::Path, k, None, true),
            ("param" | "hasParam", Some(k)) if s.fw == "pistache" => {
                let k = k.trim_start_matches(':');
                s.param(Place::Path, k, None, true);
            }
            ("get" | "has", Some(k)) if who == "query" => s.param(Place::Query, k, None, false),
            ("value_or", Some(k)) if self.is_query(s, on) => s.param(Place::Query, k, None, false),
            ("opt_value" | "value_or", _) if args.len() > 1 && on.is_none() => {
                let Some(k) = s.text(&args[1].v) else {
                    return false;
                };
                if self.is_form(s, Some(&args[0].v)) {
                    let schema = gens.first().map(|t| s.sink.schema(t, s.l.file));
                    s.field(FORM, &k, schema.unwrap_or_else(text));
                } else {
                    s.param(Place::Query, &k, gens.first(), false);
                }
            }
            ("find" | "at" | "count" | "contains", Some(k)) if self.is_query(s, on) => {
                s.param(Place::Query, k, None, false);
            }
            (
                "getHeader" | "get_header_value" | "GetHeader" | "get_header" | "has_header"
                | "HasHeader" | "getRaw" | "tryGetRaw" | "header",
                Some(k),
            ) => s.param(Place::Header, k, None, false),
            ("get" | "has", Some(k)) if s.fw == "poco" && who.starts_with("req") => {
                s.param(Place::Header, k, None, false);
            }
            ("get" | "has", Some(k)) if who == "form" => s.field(FORM, k, text()),
            ("find" | "match" | "has", Some(k)) if who == "headers" => {
                s.param(Place::Header, k, None, false);
            }
            ("get_field" | "has_field" | "get_fields", Some(k)) if who == "form" => {
                s.field(MULTIPART, k, text());
            }
            ("get_file" | "has_file" | "get_file_value" | "get_files", Some(k)) => {
                s.field(MULTIPART, k, binary());
            }
            ("get_field" | "get_field_or" | "opt_value_of" | "value_of" | "has_field", _) => {
                let field = key.clone().or_else(|| {
                    // `restinio::http_field::user_agent`
                    let name = args.first()?.v.path()?;
                    let name = name.split_once("http_field.")?.1.replace('_', "-");
                    Some(name)
                });
                if let Some(k) = field {
                    s.param(Place::Header, &k, None, false);
                }
            }
            ("getCookie" | "GetCookie" | "HasCookie" | "get_cookie" | "cookie", Some(k)) => {
                s.param(Place::Cookie, k, None, false);
            }
            ("GetFormDataArg" | "HasFormDataArg" | "get_part_by_name", Some(k)) => {
                let file = name == "get_part_by_name" || uploaded(s, k);
                s.field(MULTIPART, k, if file { binary() } else { text() });
            }
            ("url_parameters", _) => {
                for (k, schema, required) in self.symbols(s, args) {
                    s.param_as(Place::Path, &k, schema, required);
                }
            }
            ("get_parameters", _) => {
                for (k, schema, required) in self.symbols(s, args) {
                    s.param_as(Place::Query, &k, schema, required);
                }
            }
            ("post_parameters", _) => {
                // A form or JSON, as its content type says.
                let mut schema = self.json(s, x);
                if schema.get("properties").is_none() {
                    schema = model::unknown_schema();
                }
                s.take(FORM, schema.clone());
                s.take(JSON, schema);
            }
            ("fromRequest" | "readBodyToDto" | "readBodyToDtoAsync", _) if gens.len() == 1 => {
                let schema = s.sink.schema(&gens[0], s.l.file);
                s.take(JSON, schema);
            }
            _ => return self.reads_json(s, x, on, name, gens, args),
        }
        true
    }

    /// Reading the body as JSON, whole, by key or into a type.
    fn reads_json(
        &self,
        s: &mut Scan<'_, '_>,
        x: &X,
        on: Option<&X>,
        name: &str,
        gens: &[Ty],
        args: &[Arg],
    ) -> bool {
        // `j["a"].get<int>()`, `body.at("a").asString()`, `j.get<User>()`
        if let (Some(on), Some(ty)) = (on, read_as(name, gens)) {
            let keyed = args.first().is_some_and(|a| s.text(&a.v).is_some());
            let way = self.way_into(s, if keyed { x } else { on }, 0);
            if let Some(way) = way.filter(|w| !w.is_empty()) {
                let schema = s.sink.schema(&ty, s.l.file);
                s.inside(JSON, &way, schema);
                return true;
            }
            // `request.param(":id").as<int>()`
            if let Some((_, "param", _, inner)) = called(on) {
                if let Some(k) = inner.first().and_then(|a| s.text(&a.v)) {
                    s.param(Place::Path, k.trim_start_matches(':'), Some(&ty), true);
                    return true;
                }
            }
            let whole = args.is_empty() && self.way_into(s, on, 0).is_some();
            if whole && !gens.is_empty() {
                let schema = s.sink.schema(&ty, s.l.file);
                s.take(JSON, schema);
                return true;
            }
        }
        // `j.get_to(user)`, `from_json(j, user)`
        let target = match name {
            "get_to" => args.first().zip(on),
            "from_json" => args.get(1).zip(args.first().map(|a| &a.v)),
            _ => None,
        };
        if let Some((to, from)) = target {
            if let (Some(way), Some(ty)) = (self.way_into(s, from, 0), s.ty(&to.v)) {
                let schema = s.sink.schema(&ty, s.l.file);
                s.inside(JSON, &way, schema);
                return true;
            }
        }
        if let Some(way) = self.way_into(s, x, 0).filter(|w| !w.is_empty()) {
            // `body.value("size", 1)`
            let usual = args
                .get(1)
                .filter(|_| matches!(name, "value" | "optValue" | "get"));
            let schema = usual.map(|a| self.json(s, &a.v));
            let schema = schema.or_else(|| sent_as(name));
            s.inside(JSON, &way, schema.unwrap_or_else(model::unknown_schema));
            return true;
        }
        if self.body_of(s, x).is_some() {
            s.take(JSON, model::unknown_schema());
            // `reader.parse(body, root)` fills its second argument.
            let out = args.iter().skip(1).find_map(|a| match &a.v.e {
                E::Name(parts, _) if parts.len() == 1 => Some(Rc::clone(&parts[0])),
                _ => None,
            });
            if let Some(name) = out {
                s.l.vars.insert(name, (None, Some(Rc::clone(x))));
            }
            return true;
        }
        false
    }

    /// The steps from the JSON body to the value an expression takes out of it.
    fn way_into(&self, s: &Scan<'_, '_>, x: &X, depth: u32) -> Option<Vec<Step>> {
        if depth > 12 {
            return None;
        }
        if self.body_of(s, x).is_some() {
            return Some(Vec::new());
        }
        let (base, step) = match &x.e {
            E::Name(..) => {
                let from = s.origin(x);
                if Rc::ptr_eq(&from, x) {
                    return None;
                }
                return self.way_into(s, &from, depth + 1);
            }
            E::Index(base, args) => (base, s.step(args).unwrap_or(Step::Any)),
            E::Call(f, args) => {
                let E::Dot(Some(base), name, _) = &f.e else {
                    return None;
                };
                let Some(first) = args.first() else {
                    // The same value held in another way.
                    let same = matches!(
                        &**name,
                        "get"
                            | "value"
                            | "extract"
                            | "as_array"
                            | "as_object"
                            | "items"
                            | "GetArray"
                            | "GetObject"
                            | "lo"
                            | "begin"
                    );
                    return same.then(|| self.way_into(s, base, depth + 1)).flatten();
                };
                let keyed = matches!(
                    &**name,
                    "at" | "value"
                        | "get"
                        | "contains"
                        | "has"
                        | "isMember"
                        | "HasMember"
                        | "HasKey"
                        | "getValue"
                        | "optValue"
                        | "has_field"
                        | "find"
                        | "getArray"
                        | "getObject"
                        | "count"
                        | "isArray"
                        | "isObject"
                );
                if !keyed {
                    return None;
                }
                let step = match s.text(&first.v) {
                    Some(k) => Step::Key(k),
                    None if matches!(first.v.e, E::Num(_)) => Step::Item,
                    None => return None,
                };
                (base, step)
            }
            _ => return None,
        };
        let mut way = self.way_into(s, base, depth + 1)?;
        way.push(step);
        Some(way)
    }

    /// The media type of a file that is sent.
    fn file(&self, s: &Scan<'_, '_>, args: &[Arg]) -> String {
        let told = args.iter().find_map(|a| mime_of(s, &a.v));
        told.unwrap_or_else(|| {
            let name = args.iter().find_map(|a| s.text(&a.v));
            name.and_then(|n| mime_of_file(&n))
                .unwrap_or("*/*")
                .to_owned()
        })
    }

    fn is_form(&self, s: &Scan<'_, '_>, on: Option<&X>) -> bool {
        let from = on.map(|on| s.origin(on));
        from.is_some_and(|x| match called(&x) {
            Some((_, "get_body_params", ..)) => true,
            // `parse_query(req->body())`
            Some((_, "parse_query", _, args)) => args.iter().any(|a| raw_body(&s.origin(&a.v))),
            _ => false,
        })
    }

    fn is_query(&self, s: &Scan<'_, '_>, on: Option<&X>) -> bool {
        !self.is_form(s, on)
            && on.is_some_and(|on| {
                matches!(
                    &*last_of(&s.origin(on)),
                    "parse_query"
                        | "split_query"
                        | "getQueryParameters"
                        | "getParameters"
                        | "parameters"
                )
            })
    }

    /// What is put into the response. Gives whether the call was one of these.
    fn answers(&self, s: &mut Scan<'_, '_>, x: &X) -> bool {
        let Some((on, name, _, args)) = called(x) else {
            return false;
        };
        let arg = |i: usize| args.get(i).map(|a| &a.v);
        let codes = |s: &Scan<'_, '_>, i: usize| arg(i).map(|x| s.statuses(x)).unwrap_or_default();
        match name {
            "response" if s.fw == "crow" && on.is_none() => self.crow_response(s, args),
            "newHttpJsonResponse" => {
                let schema = arg(0).map(|x| self.json(s, x));
                s.fresh(&[], Some(JSON), schema);
            }
            "newHttpResponse" => {
                let status = codes(s, 0);
                let mime = arg(1).and_then(|x| mime_of(s, x));
                // Without a word about it Drogon says that it is HTML.
                let mime = match (&mime, arg(1)) {
                    (None, None) => Some(HTML),
                    (mime, _) => mime.as_deref(),
                };
                s.fresh(&status, mime, mime.map(|_| text()));
            }
            "newHttpViewResponse" => s.fresh(&[], Some(HTML), Some(text())),
            // Written to what `response.send()` gave.
            "stringify" | "condense" if s.fw == "poco" => {
                let value =
                    on.filter(|o| !last_of(o).starts_with("Stringifier") && last_of(o) != "JSON");
                if let Some(x) = value.or(arg(0)) {
                    let schema = self.json(s, x);
                    self.amend(s, schema);
                }
            }
            "createShared" if s.fw == "oat++" && x_owner(x) == "OutgoingResponse" => {
                let status = codes(s, 0);
                s.fresh(&status, None, None);
            }
            "newStreamResponse" => s.fresh(&[], Some(BYTES), Some(binary())),
            "newFileResponse" => {
                let mime = self.file(s, args);
                s.fresh(&[], Some(&mime), Some(binary()));
            }
            "newRedirectionResponse" => s.fresh(&[302], None, None),
            "newNotFoundResponse" => s.fresh(&[404], None, None),
            "newCustomHttpResponse" | "toResponse" if s.fw == "drogon" => {
                let schema = arg(0).map(|x| self.json(s, x));
                s.fresh(&[], Some(JSON), schema);
            }
            "setStatusCode" | "setStatus" | "setStatusAndReason" | "SetStatus"
            | "SetResponseStatus" | "set_status" | "set_status_code" | "setResponseStatus"
            | "status_line" => {
                let status = codes(s, 0);
                s.set_status(&status);
            }
            "setContentTypeCode"
            | "setContentTypeString"
            | "setContentType"
            | "SetContentType"
            | "setMime"
            | "setContentTypeCodeAndCustomString" => {
                if let Some(mime) = arg(0).and_then(|x| mime_of(s, x)) {
                    s.set_mime(&mime);
                }
            }
            "append_header" | "set_header" | "add_header" | "putHeader" | "addHeader"
            | "SetHeader" | "insertHeader" | "putHeader_Unsafe" => self.header(s, args),
            "add" if on.is_some_and(|o| last_of(o) == "headers") => {
                if let Some(mime) = arg(0).and_then(|x| mime_of(s, x)) {
                    s.set_mime(&mime);
                }
            }
            "set_body" | "setBody" | "append_body" | "append_chunk" | "set_chunked_body" => {
                if let Some(x) = arg(0) {
                    let mime = s.drafts.first().and_then(|d| d.mime.clone());
                    let schema = self.written(s, x, mime.as_deref());
                    s.set_schema(schema);
                }
            }
            "set_content" => {
                let mime = arg(args.len().saturating_sub(1)).and_then(|x| mime_of(s, x));
                let schema = arg(0).map(|x| self.written(s, x, mime.as_deref()));
                s.set_mime(mime.as_deref().unwrap_or(TEXT));
                s.set_schema(schema.unwrap_or_else(model::unknown_schema));
            }
            "set_content_provider" | "set_chunked_content_provider" | "set_file_content" => {
                let mime = args.iter().find_map(|a| mime_of(s, &a.v));
                s.set_mime(mime.as_deref().unwrap_or(BYTES));
                s.set_schema(binary());
            }
            "set_redirect" => {
                let mut status = codes(s, 1);
                if status.is_empty() {
                    status.push(302);
                }
                s.set_status(&status);
            }
            "set_static_file_info" => {
                let mime = self.file(s, args);
                s.set_mime(&mime);
                s.set_schema(binary());
            }
            "create_response" | "createResponse" | "createDtoResponse" => {
                self.create(s, name, args);
            }
            "http_response" if on.is_none() => {
                let status = codes(s, 0);
                s.fresh(&status, None, None);
            }
            "done" if s.fw == "restinio" => s.send(),
            "reply" => self.reply(s, args),
            "close" if s.fw == "restbed" && !args.is_empty() => self.reply(s, args),
            "write_json" => {
                let all = self.symbols(s, args);
                let schema = if all.is_empty() {
                    arg(0).map_or_else(model::unknown_schema, |x| self.json(s, x))
                } else {
                    let names = all.iter().map(|(n, ..)| n.clone()).collect();
                    let props = all.into_iter().map(|(n, v, _)| (n, v)).collect();
                    model::object_schema(props, names)
                };
                s.set_mime(JSON);
                s.set_schema(schema);
            }
            "write_file" => {
                s.set_mime(BYTES);
                s.set_schema(binary());
            }
            "write" if s.fw == "lithium" || s.fw == "crow" => {
                if let Some(x) = arg(0) {
                    let mime = s.drafts.first().and_then(|d| d.mime.clone());
                    let schema = self.written(s, x, mime.as_deref());
                    s.set_schema(schema);
                }
            }
            "end" if s.fw == "crow" => {
                if let Some(x) = arg(0) {
                    let schema = self.written(s, x, None);
                    s.set_schema(schema);
                }
                s.send();
            }
            "redirect" => {
                let code = if s.fw == "crow" { 307 } else { 302 };
                s.set_status(&[code]);
            }
            "send" | "sendBuffer" | "sendMethodNotAllowed" | "sendFile" | "serveFile" => {
                self.send(s, name, args);
            }
            "requireAuthentication" => s.answer(401, None, None),
            "OATPP_ASSERT_HTTP" => {
                for code in codes(s, 1) {
                    s.answer(code, Some(TEXT), Some(text()));
                }
            }
            _ => return self.fails(s, x, name, args),
        }
        true
    }

    /// Errors that are thrown and answered by the framework.
    fn fails(&self, s: &mut Scan<'_, '_>, x: &X, name: &str, args: &[Arg]) -> bool {
        let path = match &x.e {
            E::Call(f, _) => f.path().unwrap_or_default(),
            _ => String::new(),
        };
        let code = match name {
            "HttpError" | "Error" if s.fw == "oat++" => {
                args.first().and_then(|a| s.statuses(&a.v).first().copied())
            }
            _ if path.contains("http_error.") => crate::langs::tokens::out::status_code(name),
            _ if s.fw != "userver" => None,
            "ClientError" | "RequestParseError" => Some(400),
            "ResourceNotFound" => Some(404),
            "Unauthorized" => Some(401),
            "InternalServerError" => Some(500),
            "ConflictError" => Some(409),
            "CustomHandlerException" => {
                args.first().and_then(|a| s.statuses(&a.v).first().copied())
            }
            _ => None,
        };
        match code {
            Some(code) => {
                s.answer(code, Some(TEXT), Some(text()));
                true
            }
            None => false,
        }
    }

    fn header(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let [name, value, ..] = args else { return };
        let shown = s.text(&name.v).unwrap_or_else(|| last_of(&name.v));
        let shown = shown.to_ascii_lowercase().replace(['-', '_'], "");
        if shown == "contenttype" {
            if let Some(mime) = mime_of(s, &value.v) {
                s.set_mime(&mime);
            }
        }
    }

    /// `crow::response(code)`, `(code, body)`, `(body)`, `(type, body)` and
    /// `(code, type, body)`.
    fn crow_response(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let status = args.first().map(|a| s.statuses(&a.v)).unwrap_or_default();
        let rest = &args[usize::from(!status.is_empty())..];
        match rest {
            [] => s.fresh(&status, None, None),
            [body] => {
                let schema = self.written(s, &body.v, None);
                s.fresh(&status, None, Some(schema));
            }
            [mime, body, ..] => {
                let mime = mime_of(s, &mime.v).or_else(|| {
                    let short = s.text(&mime.v)?;
                    let known = match short.as_str() {
                        "json" => JSON,
                        "html" => HTML,
                        "txt" => TEXT,
                        _ => return None,
                    };
                    Some(known.to_owned())
                });
                let schema = self.written(s, &body.v, mime.as_deref());
                s.fresh(&status, mime.as_deref(), Some(schema));
            }
        }
    }

    fn create(&self, s: &mut Scan<'_, '_>, name: &str, args: &[Arg]) {
        let status = args.first().map(|a| s.statuses(&a.v)).unwrap_or_default();
        let body = args.get(1).map(|a| &a.v);
        match (name, body) {
            ("createDtoResponse", Some(x)) => {
                let schema = self.json(s, x);
                s.fresh(&status, Some(JSON), Some(schema));
            }
            ("createResponse", Some(x)) => {
                let schema = self.written(s, x, None);
                s.fresh(&status, None, Some(schema));
            }
            _ => s.fresh(&status, None, None),
        }
    }

    /// The body of the answer that was just begun.
    fn amend(&self, s: &mut Scan<'_, '_>, schema: Value) {
        for draft in s.drafts.clone() {
            let mime = draft.mime.as_deref().unwrap_or(JSON);
            s.answer(
                draft.status.unwrap_or(200),
                Some(mime),
                Some(schema.clone()),
            );
        }
    }

    fn reply(&self, s: &mut Scan<'_, '_>, args: &[Arg]) {
        let Some(first) = args.first() else { return };
        let status = s.statuses(&first.v);
        if status.is_empty() {
            // A response that was put together before.
            s.send();
            return;
        }
        let mime = args.get(2).and_then(|a| mime_of(s, &a.v));
        let schema = args.get(1).map(|a| self.written(s, &a.v, mime.as_deref()));
        for code in status {
            s.answer(code, mime.as_deref(), schema.clone());
        }
    }

    fn send(&self, s: &mut Scan<'_, '_>, name: &str, args: &[Arg]) {
        let status = args.first().map(|a| s.statuses(&a.v)).unwrap_or_default();
        match name {
            "sendMethodNotAllowed" => s.answer(405, None, None),
            "serveFile" | "sendFile" => {
                let mime = self.file(s, args);
                s.answer(200, Some(&mime), Some(binary()));
            }
            "send" if !status.is_empty() => {
                let set = s.drafts.first().and_then(|d| d.mime.clone());
                let mime = args.get(2).and_then(|a| mime_of(s, &a.v)).or(set);
                let schema = args.get(1).map(|a| self.written(s, &a.v, mime.as_deref()));
                for code in status {
                    s.answer(code, mime.as_deref(), schema.clone());
                }
                s.fresh(&[], None, None);
            }
            _ => {
                // What is written to the stream afterwards is not followed.
                let mime = s.drafts.first().and_then(|d| d.mime.clone());
                if let (Some(mime), true) = (mime, s.fw == "poco") {
                    let schema = if mime == JSON {
                        model::unknown_schema()
                    } else {
                        text()
                    };
                    s.set_schema(schema);
                } else if s.drafts.iter().all(|d| d.status.is_none()) {
                    s.set_status(&[200]);
                }
                s.send();
            }
        }
    }
}

/// The class a static function is called on.
fn x_owner(x: &X) -> String {
    let path = match &x.e {
        E::Call(f, _) => f.path().unwrap_or_default(),
        _ => String::new(),
    };
    path.rsplit('.').nth(1).unwrap_or("").to_owned()
}

/// `UserAgent` as the header `User-Agent`.
fn dashed(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('-');
        }
        out.push(c);
    }
    out
}

/// What a value of the body has to be for a call with this name.
fn sent_as(name: &str) -> Option<Value> {
    match name {
        "getArray" | "as_array" | "GetArray" => Some(json!({"type": "array", "items": {}})),
        "getObject" | "as_object" | "GetObject" => Some(json!({"type": "object"})),
        _ => None,
    }
}

/// Whether nothing is known of a value, or of the elements of a list.
fn open(schema: &Value) -> bool {
    model::is_unknown_schema(schema) || schema.get("items").is_some_and(open)
}

/// Whether a type takes a body of several parts to pieces.
fn reads_parts(ty: &Ty) -> bool {
    ty.is(&["MultiPartParser"])
        || ty.is(&["message", "message_view"]) && ty.path.contains("multipart")
}

/// The object of these fields.
fn object(all: Vec<(String, Value, bool)>) -> Value {
    let must = all
        .iter()
        .filter(|(.., must)| *must)
        .map(|(k, ..)| k.clone())
        .collect();
    model::object_schema(all.into_iter().map(|(k, v, _)| (k, v)).collect(), must)
}

/// The schema of what is inside a value with this schema.
fn held(on: &Value, step: &Step) -> Value {
    let of = match step {
        Step::Key(k) => on.get("properties").and_then(|p| p.get(k)),
        Step::Item => on.get("items"),
        Step::Any => on.get("additionalProperties").filter(|v| v.is_object()),
    };
    of.cloned().unwrap_or_else(model::unknown_schema)
}

/// Whether an expression makes a response of the framework.
fn makes_response(x: &X) -> bool {
    called(x).is_some_and(|(_, name, ..)| {
        matches!(
            name,
            "response"
                | "newHttpJsonResponse"
                | "newHttpResponse"
                | "newHttpViewResponse"
                | "newFileResponse"
                | "newRedirectionResponse"
                | "newNotFoundResponse"
                | "newCustomHttpResponse"
                | "newStreamResponse"
                | "createResponse"
                | "createDtoResponse"
                | "http_response"
        )
    })
}

impl Body for CppBody {
    fn see(&self, s: &mut Scan<'_, '_>, x: &X) {
        match &x.e {
            E::Call(f, args) => {
                if self.asks(s, x) || self.answers(s, x) {
                    return;
                }
                // `callback(resp)`
                let callback = matches!(&f.e, E::Name(p, _) if p.len() == 1);
                if let ([one], true) = (&args[..], callback) {
                    let ours = s.ty(&one.v).is_some_and(|t| carries(&t))
                        || makes_response(&s.origin(&one.v));
                    let named = last_of(x);
                    let known = s.l.vars.get(&*named).is_some_and(|(t, _)| {
                        // The type of the callback may have a name of its own.
                        t.as_ref().is_none_or(|t| !carries(t))
                    });
                    if ours && (known || named == "_return") {
                        s.send();
                    }
                }
                if raw_body(f) && args.is_empty() {
                    self.raw(s);
                }
            }
            E::Index(base, args) => {
                if let Some(way) = self.way_into(s, x, 0) {
                    s.inside(JSON, &way, model::unknown_schema());
                    return;
                }
                let Some(key) = args.first().and_then(|a| s.text(&a.v)) else {
                    return;
                };
                if self.is_form(s, Some(base)) {
                    s.field(FORM, &key, text());
                } else if self.is_query(s, Some(base)) {
                    s.param(Place::Query, &key, None, false);
                } else if last_of(base) == "params" && s.fw == "restinio" {
                    s.param(Place::Path, &key, None, true);
                }
            }
            E::Dot(Some(_), name, _) if &**name == "body" && raw_body(x) => self.raw(s),
            E::Assign(to, v) => {
                let E::Dot(Some(_), field, _) = &to.e else {
                    return;
                };
                match &**field {
                    "status" | "code" => {
                        let status = s.statuses(v);
                        s.set_status(&status);
                    }
                    "body" if s.fw == "crow" => {
                        let mime = s.drafts.first().and_then(|d| d.mime.clone());
                        let schema = self.written(s, v, mime.as_deref());
                        s.set_schema(schema);
                    }
                    _ => {}
                }
            }
            E::Let(_, Some(ty), None) if carries(ty) => s.fresh(&[], None, None),
            E::Let(_, Some(ty), _) if reads_parts(ty) => s.take(MULTIPART, model::unknown_schema()),
            _ => {}
        }
    }

    fn give(&self, s: &mut Scan<'_, '_>, x: &X) {
        let from = s.origin(x);
        let response = makes_response(&from) || s.ty(x).is_some_and(|t| carries(&t));
        if response {
            s.send();
            return;
        }
        match s.fw {
            "crow" | "generic" => {}
            "userver" => {
                // The returned value is the body, whatever was set before.
                let mime = s.drafts.first().and_then(|d| d.mime.clone());
                if matches!(&x.e, E::Null) {
                    return;
                }
                let blank = match &x.e {
                    E::List(all) => all.is_empty(),
                    E::Make(None, all) => all.is_empty(),
                    _ => false,
                };
                if blank {
                    // An empty text, or JSON's null.
                    if self.json {
                        s.set_mime(JSON);
                        s.set_schema(json!({"nullable": true}));
                    } else if s.drafts.iter().all(|d| d.status.is_none()) {
                        s.set_status(&[200]);
                    }
                    s.send();
                    return;
                }
                let schema = self.json(s, x);
                let object = schema.get("type").and_then(Value::as_str) != Some("string")
                    && !model::is_unknown_schema(&schema);
                let is_json = object || self.json || mime.as_deref() == Some(JSON);
                // Without a word about it no type is sent, which means this one.
                let usual = if is_json { JSON } else { BYTES };
                s.set_mime(mime.as_deref().unwrap_or(usual));
                s.set_schema(if is_json { schema } else { text() });
                s.send();
                return;
            }
            _ => return,
        }
        if let E::Num(n) = &x.e {
            s.answer(*n, None, None);
            return;
        }
        if matches!(&x.e, E::Null | E::Bool(_) | E::Other(_)) {
            return;
        }
        if last_of(x).starts_with("render") {
            s.answer(200, Some(HTML), Some(text()));
            return;
        }
        let schema = self.json(s, x);
        if schema.get("type").and_then(Value::as_str) == Some("string") {
            s.answer(200, Some(TEXT), Some(schema));
        } else {
            s.answer(200, Some(JSON), Some(schema));
        }
    }

    fn passes(&self, f: &Func) -> bool {
        f.params.iter().any(|p| carries(&p.ty)) || f.ret.as_ref().is_some_and(carries)
    }

    fn value(&self, s: &mut Scan<'_, '_>, x: &X) -> Value {
        self.json(s, x)
    }

    fn body_of(&self, s: &Scan<'_, '_>, x: &X) -> Option<&'static str> {
        if x.path().is_some_and(|p| p == BODY) {
            return Some(JSON);
        }
        let (on, name, _, args) = called(x)?;
        let path = match &x.e {
            E::Call(f, _) => f.path().unwrap_or_default().to_ascii_lowercase(),
            _ => String::new(),
        };
        let known = match name {
            "getJsonObject" | "jsonObject" | "extract_json" => true,
            "get" | "value" | "extract" if args.is_empty() => {
                // The value of a pointer or a task.
                return on.and_then(|on| self.body_of(s, &s.origin(on)));
            }
            "then" => false,
            "load" => path.contains("json"),
            "parse" | "Parse" | "FromString" | "parseFromStream" | "json_decode"
            | "from_string" | "readFromString" | "decode" => args
                .iter()
                .any(|a| raw_body(&a.v) || raw_body(&s.origin(&a.v))),
            _ => false,
        };
        known.then_some(JSON)
    }

    fn arm_methods(&self, _: &Scan<'_, '_>, _: Option<&X>, pat: &Toks) -> Vec<String> {
        arm_methods(pat)
    }
}

impl CppBody {
    /// The body is read; as what is only known when it is parsed.
    fn raw(&self, s: &mut Scan<'_, '_>) {
        if matches!(s.out.request, Request::None) {
            s.out.request = Request::Unknown;
        }
    }
}

/// The methods a condition such as `req.method == "GET"` or a case names.
pub(super) fn arm_methods(pat: &Toks) -> Vec<String> {
    use crate::langs::tokens::generic::method_name;
    use crate::langs::tokens::lex::K;
    // A negated or combined condition says something else.
    let plain = !pat.iter().any(|t| t.is("!=") || t.is("!") || t.is("&&"));
    let about = pat.iter().any(|t| {
        t.id()
            .is_some_and(|w| w.to_ascii_lowercase().contains("method"))
    });
    let label = pat.iter().all(|t| t.k == K::Id || t.is("::"));
    if !plain || !(about || label) {
        return Vec::new();
    }
    pat.iter()
        .filter(|t| matches!(t.k, K::Id | K::Str))
        .filter_map(|t| {
            let last = t.s.rsplit('_').find(|p| !p.is_empty())?;
            // `kPost`
            let short = last
                .strip_prefix('k')
                .filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase()));
            let last = short.unwrap_or(if label {
                last.trim_start_matches('k')
            } else {
                last
            });
            method_name(last)
        })
        .collect()
}
