//! The request and response objects of the frameworks, and views that hold them.

use std::rc::Rc;

use serde_json::{json, Value};

use super::around::{PART, READER};
use super::eval::boolean;
use super::interp::{Given, Py};
use super::replies::{plain_mime, status_of};
use super::types::last;
use crate::ast::Nd;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Http, Slot, Val};
use crate::model::{is_unknown_schema, object_schema, unknown_schema, Scheme};

/// The request or response object a type stands for.
pub(super) fn request_type(pkg: &str, name: &str) -> Option<Http> {
    let word = last(name);
    Some(match (pkg, word) {
        ("fastapi" | "starlette", "Request" | "HTTPConnection") => Http::Request("starlette"),
        ("fastapi" | "starlette", "Response") => Http::Response("starlette"),
        ("django", "HttpRequest" | "WSGIRequest" | "ASGIRequest") => Http::Request("django"),
        ("rest_framework", "Request") => Http::Request("drf"),
        ("aiohttp", "Request" | "BaseRequest") => Http::Request("aiohttp"),
        ("sanic", "Request") => Http::Request("sanic"),
        ("falcon", "Request") => Http::Request("falcon"),
        ("falcon", "Response") => Http::Response("falcon"),
        ("litestar", "Request") => Http::Request("litestar"),
        ("flask" | "quart", "Request") => Http::Request("flask"),
        ("pyramid", "Request") => Http::Request("pyramid"),
        _ => return None,
    })
}

/// Objects a library keeps for the request that is being answered.
pub(super) fn object(pkg: &str, name: &str) -> Option<Http> {
    Some(match (pkg, name) {
        ("flask" | "quart", "request") => Http::Request("flask"),
        ("flask" | "quart", "session") => Http::Session,
        ("flask" | "quart", "g") => Http::Context("state"),
        ("bottle", "request") => Http::Request("bottle"),
        ("bottle", "response") => Http::Response("bottle"),
        (
            "flask_login" | "flask_jwt_extended" | "flask_security" | "flask_praetorian",
            "current_user",
        ) => Http::User,
        _ => return None,
    })
}

fn slot_of(what: &Http) -> Option<Slot> {
    Some(match what {
        Http::Query => Slot::Query,
        Http::Params => Slot::Path,
        Http::Headers => Slot::Header,
        Http::Cookies => Slot::Cookie,
        Http::Body => Slot::Body,
        Http::Form | Http::Files => Slot::Form,
        _ => return None,
    })
}

/// The framework of a class that answers requests.
pub(super) fn view_family(class: &Rc<Class>) -> Option<&'static str> {
    for (pkg, name) in class.outside_bases() {
        let found = match pkg.as_str() {
            "flask" | "quart" if name.contains("View") => "flask",
            "flask_restful" => "restful",
            "flask_restx" => "restx",
            "flask_smorest" => "smorest",
            "rest_framework" if !name.starts_with("serializers") => "drf",
            "django" if name.contains("views") || name.contains("mixins") => "django",
            "starlette" | "fastapi" if name.contains("HTTPEndpoint") => "starlette",
            "aiohttp" if name.ends_with("View") => "aiohttp",
            "aiohttp_cors" => "aiohttp",
            "tornado" if name.ends_with("RequestHandler") => "tornado",
            "sanic" if name.ends_with("HTTPMethodView") => "sanic",
            "litestar" if name.ends_with("Controller") => "litestar",
            _ => continue,
        };
        return Some(found);
    }
    None
}

impl Py {
    /// The kind of request object handlers of the current framework get.
    pub fn request_family(&self) -> &'static str {
        match self.family.get() {
            "fastapi" => "starlette",
            "restful" | "restx" | "smorest" | "apiflask" => "flask",
            "ninja" => "django",
            other => other,
        }
    }

    // ----- Reading -----

    pub fn http_get(&self, what: &Http, name: &str, at: Option<&Nd>) -> Val {
        match what {
            Http::Request(family) => match self.request_get(family, name, at) {
                val if val.is_opaque() => self.put_before(name).unwrap_or(val),
                val => val,
            },
            Http::Response(_) => match name {
                "headers" => Val::member(Val::http(what.clone()), "headers", at),
                "status" | "status_code" => {
                    let now = self.records.borrow().last().and_then(|r| r.status);
                    now.map_or_else(|| Val::shaped(json!({"type": "integer"})), Val::Int)
                }
                _ => Val::opaque(at),
            },
            Http::Context(_) => {
                if let Some(val) = self.put_before(name) {
                    if name.contains("user") {
                        self.note(|r| r.session = true);
                    }
                    return val;
                }
                if name.contains("user") || matches!(name, "auth" | "identity" | "principal") {
                    self.note(|r| r.session = true);
                    return Val::http(Http::User);
                }
                Val::opaque(at)
            }
            Http::User => {
                self.note(|r| r.session = true);
                match name {
                    "is_authenticated" | "is_staff" | "is_superuser" | "is_active"
                    | "is_anonymous" | "is_admin" => boolean(),
                    "id" | "pk" => Val::shaped(json!({"type": "integer"})),
                    "username" | "email" => Val::shaped(string_schema()),
                    _ => Val::opaque(at),
                }
            }
            Http::Session => {
                self.note(|r| r.session = true);
                Val::opaque(at)
            }
            Http::Field(slot, key) if key == PART => match name {
                "name" => Val::member(Val::http(Http::Field(*slot, key.clone())), name, at),
                _ => self.part_use(name),
            },
            Http::Field(slot, key)
                if matches!(name, "filename" | "content_type" | "file" | "size")
                    && !self.is_file(*slot, key)
                    && matches!(
                        self.family.get(),
                        "starlette" | "fastapi" | "litestar" | "aiohttp"
                    ) =>
            {
                self.file_by_use(*slot, key, name);
                match name {
                    "file" => Val::opaque(at),
                    "size" => Val::shaped(json!({"type": "integer"})),
                    _ => Val::shaped(string_schema()),
                }
            }
            Http::Field(slot, key) => match name {
                // An uploaded file
                "filename" | "name" | "content_type" | "mimetype" | "file" | "stream" | "read"
                | "file_name" | "body" | "type" | "raw_filename"
                    if self.is_file(*slot, key) =>
                {
                    if name == "file" || name == "stream" {
                        Val::opaque(at)
                    } else {
                        Val::shaped(string_schema())
                    }
                }
                // A field of WebOb that is asked for its file.
                "filename" | "file" if *slot == Slot::Form && self.family.get() == "pyramid" => {
                    self.note(|r| {
                        r.refine(*slot, key, json!({"type": "string", "format": "binary"}))
                    });
                    if name == "file" {
                        Val::opaque(at)
                    } else {
                        Val::shaped(string_schema())
                    }
                }
                _ => Val::opaque(at),
            },
            Http::Query
            | Http::Form
            | Http::Files
            | Http::Headers
            | Http::Cookies
            | Http::Params => {
                // Bottle and web.py read fields as attributes.
                if matches!(self.family.get(), "bottle") && !name.starts_with('_') {
                    return self.read_part(what, name, false);
                }
                // headers.authorization of Sanic, headers.x_token
                if matches!(what, Http::Headers) && self.family.get() == "sanic" {
                    return self.read_part(what, &name.replace('_', "-"), false);
                }
                Val::opaque(at)
            }
            Http::Url => match name {
                "query" => Val::http(Http::Query),
                "path" | "netloc" | "scheme" | "hostname" => Val::shaped(string_schema()),
                _ => Val::http(Http::Url),
            },
            _ => Val::opaque(at),
        }
    }

    /// What other code put on the request or its context before.
    fn put_before(&self, name: &str) -> Option<Val> {
        let val = self
            .shared
            .borrow()
            .get(&format!("local:put:{name}"))
            .cloned()?;
        (!val.is_opaque() && !val.is_nothing() && !matches!(val, Val::Null)).then_some(val)
    }

    fn is_file(&self, slot: Slot, key: &str) -> bool {
        self.records.borrow().last().is_some_and(|r| {
            r.reads.iter().any(|x| {
                x.slot == slot && x.name == key && x.schema.get("format") == Some(&json!("binary"))
            })
        })
    }

    fn request_get(&self, family: &'static str, name: &str, at: Option<&Nd>) -> Val {
        let part = match (family, name) {
            ("falcon" | "bottle" | "pyramid", "params") => Http::Query,
            (_, "args" | "query_args" | "query_params" | "query" | "GET" | "query_arguments") => {
                Http::Query
            }
            ("flask", "values") => Http::Query,
            ("tornado", "arguments") => Http::Query,
            ("tornado", "body_arguments") => Http::Form,
            (_, "form" | "forms" | "POST") => {
                self.note(|r| r.form_whole = true);
                Http::Form
            }
            (_, "files" | "FILES") => Http::Files,
            ("falcon", "media")
            | ("pyramid", "json_body" | "json")
            | ("flask" | "sanic" | "bottle", "json")
            | ("drf", "data" | "DATA") => {
                self.note(|r| r.body_whole = true);
                Http::Body
            }
            ("flask", "data")
            | ("django" | "drf" | "tornado" | "sanic" | "bottle" | "pyramid", "body")
            | ("falcon", "stream" | "bounded_stream")
            | (_, "body_file" | "stream" | "content") => {
                return self.raw_body();
            }
            (_, "headers") => Http::Headers,
            (_, "cookies" | "COOKIES") => Http::Cookies,
            (_, "META" | "environ" | "scope") => {
                return Val::member(Val::http(Http::Request(family)), "META", at)
            }
            (_, "method" | "http_method") => Http::Method,
            (_, "view_args" | "path_params" | "match_info" | "matchdict" | "url_args") => {
                Http::Params
            }
            (_, "session") => {
                self.note(|r| r.session = true);
                Http::Session
            }
            (_, "user" | "authenticated_userid" | "unauthenticated_userid" | "identity") => {
                self.note(|r| r.session = true);
                Http::User
            }
            ("litestar" | "drf", "auth") => {
                self.note(|r| r.session = true);
                Http::User
            }
            ("flask", "authorization") | ("bottle", "auth") => {
                self.note(|r| r.scheme(Scheme::Basic));
                return Val::opaque(at);
            }
            ("drf", "version") => return Val::shaped(string_schema()),
            ("falcon", "auth") => {
                return self.read_part(&Http::Headers, "Authorization", false);
            }
            ("sanic", "token") => {
                self.note(|r| r.scheme(Scheme::Bearer));
                return Val::shaped(string_schema());
            }
            ("sanic", "credentials") => {
                self.note(|r| r.scheme(Scheme::Bearer));
                return Val::opaque(at);
            }
            (_, "state" | "ctx" | "context") => Http::Context("state"),
            ("pyramid", "response") => Http::Response("pyramid"),
            ("pyramid", "validated") => {
                let kept = self.shared.borrow().get("local:%validated").cloned();
                match kept {
                    Some(checked) => return checked,
                    None => return Val::opaque(at),
                }
            }
            ("pyramid", "errors") => return self.cornice_list(),
            ("aiohttp", "rel_url") => Http::Url,
            (
                _,
                "url" | "path" | "base_url" | "host" | "full_path" | "url_root" | "uri"
                | "fullpath" | "path_info" | "remote_addr" | "ip" | "remote" | "host_url"
                | "path_url",
            ) => Http::Url,
            (_, "is_json" | "is_secure" | "is_xhr") => return boolean(),
            (_, "app" | "registry") => {
                return self
                    .own_app()
                    .filter(|_| name == "app")
                    .unwrap_or_else(|| Val::ext("%app", &[]))
            }
            (_, "content_type" | "mimetype") => {
                // Kept, to see which one it is compared with.
                let known = self.shared.borrow().get("local:%content_type").cloned();
                return known.unwrap_or_else(|| {
                    let val = Val::shaped(string_schema());
                    self.shared
                        .borrow_mut()
                        .insert("local:%content_type".to_owned(), val.clone());
                    val
                });
            }
            (_, "user_agent") => return Val::shaped(string_schema()),
            _ => return Val::opaque(at),
        };
        Val::http(part)
    }

    fn raw_body(&self) -> Val {
        self.note(|r| r.body_whole = true);
        Val::map(vec![("%raw".to_owned(), Val::Bool(true))])
    }

    /// One value out of the query, the form, the headers and so on.
    fn read_part(&self, what: &Http, name: &str, required: bool) -> Val {
        let Some(slot) = slot_of(what) else {
            return Val::opaque(None);
        };
        if matches!(what, Http::Files) {
            self.note(|r| {
                r.read(
                    slot,
                    name,
                    json!({"type": "string", "format": "binary"}),
                    required,
                )
            });
            return Val::http(Http::Field(slot, name.to_owned()));
        }
        // A header that is asked for by its name in WSGI.
        self.read_field(slot, name, required)
    }

    pub fn field_default(&self, slot: Slot, name: &str, default: &Val) {
        let Some(json) = default.to_json().filter(|j| !j.is_null()) else {
            return;
        };
        self.note(|r| {
            let Some(read) = r
                .reads
                .iter_mut()
                .find(|x| x.slot == slot && x.name == name)
            else {
                return;
            };
            read.required = false;
            // body.get("tags", [])
            if matches!(json, Value::Array(_) | Value::Object(_)) {
                if slot == Slot::Body && is_unknown_schema(&read.schema) {
                    read.schema = match &json {
                        Value::Array(_) => super::replies::shape_of(&json),
                        _ => json!({"type": "object"}),
                    };
                }
                return;
            }
            let kind = match &json {
                Value::Bool(_) => "boolean",
                Value::Number(n) if n.is_i64() => "integer",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => return,
            };
            // The text '1' as a default says nothing about the type.
            if is_unknown_schema(&read.schema) || read.schema == string_schema() && kind != "string"
            {
                read.schema = json!({ "type": kind });
            }
            if read.schema.get("type") == Some(&json!(kind)) && json != json!("") {
                read.schema["default"] = json;
            }
        });
    }

    pub fn http_item(&self, what: &Http, key: &Val, nd: &Nd) -> Val {
        if matches!(what, Http::Session | Http::User) {
            self.note(|r| r.session = true);
            return Val::opaque(Some(nd));
        }
        let Some(name) = self.text_of(key) else {
            // request.files['photo'][0]
            if let (Http::Field(slot, outer), Some(_)) = (what, key.as_int()) {
                if self.is_file(*slot, outer) {
                    return Val::http(what.clone());
                }
            }
            if key.as_int().is_some() && matches!(what, Http::Body) {
                self.note(|r| r.body_whole = true);
            } else {
                self.whole_part(what);
            }
            return Val::opaque(Some(nd));
        };
        match what {
            Http::Params => {
                let known = self
                    .shared
                    .borrow()
                    .get("local:%params")
                    .and_then(|p| p.entry(&name));
                known.unwrap_or_else(|| self.read_part(what, &name, true))
            }
            // An uploaded file of Tornado is a table.
            Http::Field(slot, outer) if self.is_file(*slot, outer) => match name.as_str() {
                "filename" | "content_type" | "body" => Val::shaped(string_schema()),
                _ => Val::opaque(Some(nd)),
            },
            Http::Field(_, outer) if outer == PART => Val::opaque(Some(nd)),
            // request['user'] of aiohttp
            Http::Request(_) | Http::Context(_) => {
                if name.contains("user") {
                    self.note(|r| r.session = true);
                    return Val::http(Http::User);
                }
                Val::opaque(Some(nd))
            }
            Http::Field(slot, outer) => self.nested(*slot, outer, &name, true),
            _ => {
                // Path parameters of Django's kwargs are always there.
                self.read_part(what, &name, !matches!(what, Http::Headers | Http::Cookies))
            }
        }
    }

    /// A value inside a value of the body.
    fn nested(&self, slot: Slot, outer: &str, name: &str, required: bool) -> Val {
        self.note(|r| {
            let Some(read) = r
                .reads
                .iter_mut()
                .find(|x| x.slot == slot && x.name == outer)
            else {
                return;
            };
            if is_unknown_schema(&read.schema) {
                read.schema = object_schema(Vec::new(), Vec::new());
            }
            let Some(props) = read
                .schema
                .get_mut("properties")
                .and_then(Value::as_object_mut)
            else {
                return;
            };
            let first = !props.contains_key(name);
            props.entry(name.to_owned()).or_insert_with(unknown_schema);
            if required && first {
                match read
                    .schema
                    .get_mut("required")
                    .and_then(Value::as_array_mut)
                {
                    Some(list) => list.push(json!(name)),
                    None => read.schema["required"] = json!([name]),
                }
            }
        });
        Val::opaque(None)
    }

    /// A part of the request went somewhere as a whole.
    pub fn whole_part(&self, what: &Http) {
        self.note(|r| match what {
            Http::Body => r.body_whole = true,
            Http::Form | Http::Files => r.form_whole = true,
            Http::Request(_) => r.lost = true,
            Http::Session | Http::User => r.session = true,
            _ => {}
        });
    }

    // ----- Calls -----

    pub fn http_call(&self, what: &Http, name: &str, given: Given, at: Option<&Nd>) -> Val {
        match what {
            Http::Request(family) => self.request_call(family, name, given, at),
            Http::Response(_) => {
                match name {
                    "set_header" | "append_header" => {
                        if let (Some(key), Some(val)) = (given.text(0, "name"), given.args.get(1)) {
                            self.http_set_item(what, &key, val.clone());
                        }
                    }
                    "set_headers" => {
                        for (key, val) in given.args.first().map(Val::entries).unwrap_or_default() {
                            self.http_set_item(what, &key, val);
                        }
                    }
                    "set_stream" => {
                        let one = Val::shaped(json!({"type": "string", "format": "binary"}));
                        self.amend_body(&one, None);
                    }
                    _ => {}
                }
                Val::Null
            }
            Http::Session | Http::User => {
                self.note(|r| r.session = true);
                self.outside(&given);
                if name.starts_with("has_") || name.starts_with("is_") {
                    boolean()
                } else {
                    Val::opaque(at)
                }
            }
            Http::Field(slot, key) => self.field_call(*slot, key, name, given, at),
            Http::Method if matches!(name, "lower" | "upper") => match self.method_now() {
                Some(now) if name == "lower" => Val::str(now.to_lowercase()),
                Some(now) => Val::str(now),
                None => Val::http(Http::Method),
            },
            Http::Method | Http::Url | Http::Next | Http::Context(_) => Val::opaque(at),
            _ => self.part_call(what, name, given, at),
        }
    }

    fn part_call(&self, what: &Http, name: &str, given: Given, at: Option<&Nd>) -> Val {
        let several = matches!(
            name,
            "getlist" | "getall" | "get_all" | "get_list" | "getmany" | "get_multi"
        );
        match name {
            "get" | "getone" | "pop" | "getfirst" | "getunicode" | "setdefault"
            | "get_as_boolean" => {}
            _ if several => {}
            "items" | "multi_items" | "keys" | "values" | "allitems"
                if matches!(
                    what,
                    Http::Query | Http::Headers | Http::Cookies | Http::Form | Http::Files
                ) =>
            {
                self.whole_part(what);
                let words = || Val::shaped(string_schema());
                let item = if matches!(what, Http::Files) {
                    Val::shaped(json!({"type": "string", "format": "binary"}))
                } else {
                    words()
                };
                return Val::list(vec![match name {
                    "keys" => words(),
                    "values" => item,
                    _ => Val::list(vec![words(), item]),
                }]);
            }
            "items" | "multi_items" | "keys" | "values" | "lists" | "allitems" => {
                self.whole_part(what);
                return Val::shaped(json!({"type": "array", "items": {}}));
            }
            "dict" | "to_dict" | "copy" | "mixed" | "decode" | "__call__" | "model_dump" => {
                self.whole_part(what);
                return Val::http(what.clone());
            }
            "is_valid" | "__contains__" | "has_key" => return boolean(),
            _ => {
                self.outside(&given);
                return Val::opaque(at);
            }
        }
        let Some(key) = given.text(0, "key") else {
            self.whole_part(what);
            return Val::opaque(at);
        };
        if matches!(what, Http::Params) {
            let known = self
                .shared
                .borrow()
                .get("local:%params")
                .and_then(|p| p.entry(&key));
            if let Some(known) = known {
                return known;
            }
        }
        let required = name == "getone";
        let val = self.read_part(what, &key, required);
        let Some(slot) = slot_of(what) else {
            return val;
        };
        if several {
            let one = if matches!(what, Http::Files) {
                json!({"type": "string", "format": "binary"})
            } else {
                string_schema()
            };
            self.note(|r| r.refine(slot, &key, json!({"type": "array", "items": one})));
        }
        // args.get('page', 1, type=int)
        if let Some(kind) = given.get(2, "type") {
            if let Some(schema) = self.type_of_reader(&kind) {
                let schema = if several {
                    json!({"type": "array", "items": schema})
                } else {
                    schema
                };
                self.note(|r| r.refine(slot, &key, schema));
            }
        }
        if let Some(default) = given.get(1, "default") {
            self.field_default(slot, &key, &default);
        }
        val
    }

    /// The type a conversion function such as int gives.
    pub fn type_of_reader(&self, kind: &Val) -> Option<Value> {
        let scope = &self.module_at(0).scope;
        match kind {
            Val::Class(_) | Val::Sym(_) => {
                let schema = self.type_schema(kind, scope);
                if !is_unknown_schema(&schema) {
                    return Some(schema);
                }
                // inputs.boolean and the like of the Flask extensions
                let (_, name) = kind.ext_name()?;
                Some(match last(&name) {
                    "boolean" => json!({"type": "boolean"}),
                    "positive" | "natural" => json!({"type": "integer", "minimum": 0}),
                    "date" | "date_from_iso8601" => json!({"type": "string", "format": "date"}),
                    "datetime_from_iso8601" | "datetime_from_rfc822" => {
                        json!({"type": "string", "format": "date-time"})
                    }
                    "email" => json!({"type": "string", "format": "email"}),
                    "url" | "URL" => json!({"type": "string", "format": "uri"}),
                    "FileStorage" => json!({"type": "string", "format": "binary"}),
                    _ => return None,
                })
            }
            _ => None,
        }
    }

    fn field_call(&self, slot: Slot, key: &str, name: &str, given: Given, at: Option<&Nd>) -> Val {
        if key == READER {
            return Val::http(Http::Field(Slot::Form, PART.to_owned()));
        }
        if key == PART {
            return self.part_use(name);
        }
        self.file_by_use(slot, key, name);
        match name {
            "strip" | "lower" | "upper" | "title" | "replace" | "encode" | "startswith"
            | "endswith" | "split" | "removeprefix" | "lstrip" | "rstrip" | "partition" => {
                let unknown = self
                    .records
                    .borrow()
                    .last()
                    .and_then(|r| {
                        r.reads
                            .iter()
                            .find(|x| x.slot == slot && x.name == key)
                            .cloned()
                    })
                    .is_some_and(|x| is_unknown_schema(&x.schema));
                if unknown {
                    self.note(|r| r.refine(slot, key, string_schema()));
                }
                // Authorization: Bearer <token>
                if slot == Slot::Header && key.eq_ignore_ascii_case("authorization") {
                    let word = given.args.first().and_then(Val::as_str).unwrap_or_default();
                    let low = word.to_ascii_lowercase();
                    if low.starts_with("basic") {
                        self.note(|r| r.scheme(Scheme::Basic));
                    } else if low.starts_with("bearer") || matches!(name, "split" | "partition") {
                        self.note(|r| {
                            if !r.schemes.contains(&Scheme::Basic) {
                                r.scheme(Scheme::Bearer);
                            }
                        });
                    }
                }
                match name {
                    "startswith" | "endswith" => boolean(),
                    "split" | "partition" => {
                        Val::shaped(json!({"type": "array", "items": string_schema()}))
                    }
                    _ => Val::shaped(string_schema()),
                }
            }
            "get" => match given.text(0, "key") {
                Some(inner) => self.nested(slot, key, &inner, false),
                None => Val::opaque(at),
            },
            "read" | "save" | "decode" | "chunks" => Val::opaque(at),
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    fn request_call(&self, family: &'static str, name: &str, given: Given, at: Option<&Nd>) -> Val {
        match name {
            "json" | "get_json" | "get_media" | "load_json" => {
                self.note(|r| r.body_whole = true);
                Val::http(Http::Body)
            }
            "form" | "post" | "get_form" => {
                self.note(|r| r.form_whole = true);
                Val::http(Http::Form)
            }
            "multipart" => {
                self.note(|r| r.body("multipart/form-data", unknown_schema()));
                Val::http(Http::Field(Slot::Form, READER.to_owned()))
            }
            "body" | "read" | "text" | "get_data" | "receive_body" => self.raw_body(),
            "stream" => self.raw_body(),
            "msgpack" => {
                self.note(|r| r.body("application/x-msgpack", unknown_schema()));
                Val::opaque(at)
            }
            // response = await request.respond(content_type="text/csv")
            "respond" if family == "sanic" => {
                let made = match given.get(0, "response") {
                    Some(made) if made.entry("%reply").is_some() => made,
                    _ => {
                        let mime = given.name("content_type").and_then(|m| m.as_str());
                        let status = given.name("status").and_then(|s| s.as_int());
                        let text = Val::shaped(string_schema());
                        super::replies::reply(
                            status,
                            mime.as_deref().unwrap_or("text/plain"),
                            Some(text),
                        )
                    }
                };
                self.reply_value(&made, 200);
                Val::opaque(at)
            }
            "get_args" | "get_query_args" => Val::http(Http::Query),
            "get_header" | "get_cookie" | "get_signed_cookie" | "get_cookie_values" => {
                let part = if name == "get_header" {
                    Http::Headers
                } else {
                    Http::Cookies
                };
                match given.text(0, "name").or_else(|| given.text(0, "key")) {
                    Some(key) => self.read_part(&part, &key, given.flag("required") == Some(true)),
                    None => Val::opaque(at),
                }
            }
            "has_param" => boolean(),
            _ if family == "falcon" && name.starts_with("get_param") => {
                self.falcon_param(name, &given, at)
            }
            "url_for" | "build_absolute_uri" | "route_url" | "route_path" | "get_full_path"
            | "get_host" | "static_url" => Val::shaped(json!({"type": "string", "format": "uri"})),
            "is_disconnected" | "accepts" | "has_permission" | "is_ajax" | "client_accepts" => {
                boolean()
            }
            "find_service" => {
                let first = given.args.first().cloned().unwrap_or(Val::Nothing);
                match (&first, self.scope_at(at)) {
                    (Val::Class(_), Some(scope)) => self.value_of_type(&first, &scope),
                    _ => Val::opaque(at),
                }
            }
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    fn falcon_param(&self, name: &str, given: &Given, at: Option<&Nd>) -> Val {
        let Some(key) = given.text(0, "name") else {
            return Val::opaque(at);
        };
        let required = given.flag("required") == Some(true);
        let schema = match name
            .trim_start_matches("get_param_as_")
            .trim_start_matches("get_param")
        {
            "int" => json!({"type": "integer"}),
            "float" => json!({"type": "number"}),
            "bool" => json!({"type": "boolean"}),
            "uuid" => json!({"type": "string", "format": "uuid"}),
            "date" => json!({"type": "string", "format": "date"}),
            "datetime" => json!({"type": "string", "format": "date-time"}),
            "list" => {
                let one = given
                    .name("transform")
                    .and_then(|t| self.type_of_reader(&t))
                    .unwrap_or_else(string_schema);
                json!({"type": "array", "items": one})
            }
            "json" | "media" => json!({"type": "object"}),
            _ => string_schema(),
        };
        let mut schema = schema;
        for (from, to) in [("min_value", "minimum"), ("max_value", "maximum")] {
            if let Some(n) = given
                .name(from)
                .and_then(|v| v.to_json())
                .filter(Value::is_number)
            {
                schema[to] = n;
            }
        }
        self.note(|r| {
            r.read(Slot::Query, &key, schema.clone(), required);
        });
        if let Some(default) = given.name("default") {
            self.field_default(Slot::Query, &key, &default);
        }
        if required {
            let (mime, body) = super::replies::error_body("falcon", None);
            self.note(|r| r.reply(Some(400), mime, body));
        }
        Val::http(Http::Field(Slot::Query, key))
    }

    // ----- Writing -----

    pub fn http_set(&self, what: &Http, name: &str, val: Val) {
        match what {
            Http::Response(family) => match name {
                "status" | "status_code" | "status_int" => {
                    if *family == "falcon" {
                        self.amend_status(&val);
                    } else {
                        let status = status_of(&val);
                        self.note(|r| r.status = status);
                    }
                }
                "media" => self.amend_body(&val, Some("application/json")),
                "data" | "stream" if *family == "falcon" && val.entry("%json").is_none() => {
                    self.amend_body(
                        &Val::shaped(json!({"type": "string", "format": "binary"})),
                        None,
                    );
                }
                "text" | "body" | "data" if *family == "falcon" => self.amend_body(&val, None),
                "json_body" | "json" => self.amend_body(&val, Some("application/json")),
                "content_type" | "media_type" => {
                    if let Some(mime) = val.as_str() {
                        self.amend_mime(&plain_mime(&mime));
                    }
                }
                _ => {}
            },
            Http::Request(_) | Http::Context(_) | Http::Session => {
                if name.contains("user")
                    || matches!(name, "auth" | "identity" | "token" | "claims" | "principal")
                {
                    self.note(|r| r.user_set = true);
                }
                if !matches!(what, Http::Session) {
                    self.shared
                        .borrow_mut()
                        .insert(format!("local:put:{name}"), val);
                }
            }
            _ => {}
        }
    }

    pub fn http_set_item(&self, what: &Http, name: &str, val: Val) {
        match what {
            Http::Response(_) if name.eq_ignore_ascii_case("content-type") => {
                self.http_set(what, "content_type", val);
            }
            Http::Response(_) | Http::Headers => {}
            _ => self.http_set(what, name, val),
        }
    }

    // ----- Views -----

    /// What a view object holds besides its own attributes.
    pub fn view_get(&self, owner: &Val, class: &Rc<Class>, name: &str) -> Option<Val> {
        let family = view_family(class)?;
        let request = match family {
            "restful" | "restx" | "smorest" => "flask",
            other => other,
        };
        Some(match (family, name) {
            (_, "request" | "req") => Val::http(Http::Request(request)),
            (_, "kwargs" | "path_kwargs") => Val::http(Http::Params),
            ("tornado", "current_user") => {
                self.note(|r| r.session = true);
                // get_current_user() says which login it is.
                for scheme in self.tornado_user(owner, class) {
                    self.note(|r| r.scheme(scheme));
                }
                Val::http(Http::User)
            }
            ("tornado", "_reason") => Val::shaped(string_schema()),
            ("drf", "action") => self.shared.borrow().get("local:%action").cloned()?,
            ("drf", "model") => return None,
            _ => return None,
        })
    }

    pub fn view_method(
        &self,
        owner: &Val,
        class: &Rc<Class>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        match view_family(class) {
            Some("tornado") => self.tornado_call(name, given, at),
            Some("drf" | "django") => self.django_view_call(owner, class, name, given, at),
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    fn tornado_call(&self, name: &str, given: Given, at: Option<&Nd>) -> Val {
        match name {
            "get_argument"
            | "get_query_argument"
            | "get_body_argument"
            | "get_arguments"
            | "get_query_arguments"
            | "get_body_arguments" => {
                let Some(key) = given.text(0, "name") else {
                    return Val::opaque(at);
                };
                let bodyless = matches!(
                    self.method_now().as_deref(),
                    None | Some("GET" | "HEAD" | "DELETE" | "OPTIONS")
                );
                let slot = if name.contains("body") || !name.contains("query") && !bodyless {
                    Slot::Form
                } else {
                    Slot::Query
                };
                let many = name.ends_with('s');
                let default = given.get(1, "default").filter(|_| !many);
                let schema = if many {
                    json!({"type": "array", "items": string_schema()})
                } else {
                    string_schema()
                };
                let required = default.is_none() && !many;
                self.note(|r| r.read(slot, &key, schema, required));
                if let Some(default) = default {
                    self.field_default(slot, &key, &default);
                }
                Val::http(Http::Field(slot, key))
            }
            "get_cookie" | "get_secure_cookie" | "get_signed_cookie" => match given.text(0, "name")
            {
                Some(key) => self.read_part(&Http::Cookies, &key, false),
                None => Val::opaque(at),
            },
            "write" | "finish" => {
                if let Some(chunk) = given.args.first() {
                    let json = matches!(chunk, Val::Map(_))
                        || self.schema_of(chunk).get("type") == Some(&json!("object"));
                    let fixed = self.records.borrow().last().and_then(|r| r.mime.clone());
                    let raw = chunk.entry("%json").is_some();
                    let mime = match (&fixed, json && !raw) {
                        // A dictionary always sets it.
                        (_, true) => "application/json".to_owned(),
                        (Some(mime), _) => mime.clone(),
                        (None, false) => "text/html".to_owned(),
                    };
                    self.amend_body(chunk, Some(&mime));
                } else {
                    self.note(|r| {
                        let status = r.status;
                        r.amend(status, None);
                    });
                }
                Val::Null
            }
            "render" | "render_string" => {
                if name == "render" {
                    self.amend_body(&Val::shaped(string_schema()), Some("text/html"));
                }
                Val::shaped(string_schema())
            }
            "set_status" => {
                if let Some(status) = given.get(0, "status_code") {
                    self.amend_status(&status);
                }
                Val::Null
            }
            "set_header" | "add_header" => {
                if let (Some(key), Some(val)) = (
                    given.text(0, "name"),
                    given.args.get(1).and_then(Val::as_str),
                ) {
                    if key.eq_ignore_ascii_case("content-type") {
                        self.note(|r| r.mime = Some(plain_mime(&val)));
                    }
                }
                Val::Null
            }
            "redirect" => {
                let status = given.name("status").and_then(|s| s.as_int()).unwrap_or(
                    if given.flag("permanent") == Some(true) {
                        301
                    } else {
                        302
                    },
                );
                self.note(|r| r.reply(Some(status), None, None));
                Val::Null
            }
            "send_error" => {
                let status = given
                    .get(0, "status_code")
                    .and_then(|s| s.as_int())
                    .unwrap_or(500);
                let (mime, body) = self.tornado_error(Some(status));
                self.note(|r| r.reply(Some(status), mime, body));
                Val::Null
            }
            "get_current_user" => {
                self.note(|r| r.session = true);
                Val::http(Http::User)
            }
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    pub fn view_class_method(
        &self,
        class: &Rc<Class>,
        name: &str,
        given: Given,
        at: Option<&Nd>,
    ) -> Val {
        if let Some(val) = self.extension_call(&Val::Class(Rc::clone(class)), name, &given, at) {
            return val;
        }
        match name {
            // Kept with its class, for the route that uses it.
            "as_view" | "register" | "as_asgi" => {
                let mut items = vec![
                    ("%view".to_owned(), Val::Class(Rc::clone(class))),
                    (
                        "%line".to_owned(),
                        at.map_or(Val::Nothing, |n| Val::Int(i64::from(n.line()))),
                    ),
                ];
                // BoatViewSet.as_view({"get": "list", "post": "create"})
                let actions = given.get(0, "actions").filter(|a| matches!(a, Val::Map(_)));
                if let Some(actions) = actions.filter(|_| name == "as_view") {
                    let lower = |(m, a): (String, Val)| (m.to_lowercase(), a);
                    let table = actions.entries().into_iter().map(lower).collect();
                    items.push(("%actions".to_owned(), Val::map(table)));
                }
                items.push(("%args".to_owned(), Val::list(given.args.clone())));
                items.push(("%given".to_owned(), Val::map(given.named)));
                Val::map(items)
            }
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }
}
