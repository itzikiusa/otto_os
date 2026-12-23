//! Stand-ins for the request and the response while a handler is followed.

use serde_json::{json, Value};

use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::record::{scalar_schema, string_schema};
use crate::langs::script::value::{Http, Slot, SymKind, Ty, Val};
use crate::model::{is_unknown_schema, unknown_schema, Reply, Scheme};

const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";

impl Js {
    // ----- Reading from the request -----

    /// Note that one value is read, and give it.
    pub fn field(&self, slot: Slot, name: &str) -> Val {
        if name.is_empty() {
            return Val::opaque(None);
        }
        let name = name.to_owned();
        if slot == Slot::Path && self.is_absent(&name) {
            return Val::Nothing;
        }
        // A declared body already says what is in it.
        if matches!(slot, Slot::Body | Slot::Form) {
            let declared = self
                .records
                .borrow()
                .last()
                .and_then(|r| r.bodies.first().map(|b| b.schema.clone()));
            if let Some(schema) = declared {
                let schema = self.settled(&schema);
                if let Some(inner) = schema.get("properties").and_then(|p| p.get(&name)) {
                    return Val::shaped(inner.clone());
                }
            }
        }
        let schema = if slot == Slot::Body {
            unknown_schema()
        } else {
            string_schema()
        };
        self.note(|r| r.read(slot, &name, schema, false));
        Val::http(Http::Field(slot, name))
    }

    /// Whether the address has no such parameter: an optional one that is left
    /// out, or a group without a name in @koa/router, which has only named
    /// ones since version 14.
    fn is_absent(&self, name: &str) -> bool {
        let shared = self.shared.borrow();
        let left_out = shared.get(super::ops::ABSENT).map(|a| a.items());
        if left_out
            .unwrap_or_default()
            .iter()
            .any(|n| n.as_str().as_deref() == Some(name))
        {
            return true;
        }
        let of = |key: &str| shared.get(key).and_then(Val::as_str);
        name.parse::<usize>().is_ok()
            && of("local:%framework").as_deref() == Some("koa")
            && of("local:%file")
                .and_then(|file| self.major(&file, "@koa/router"))
                .is_some_and(|n| n >= 14)
    }

    /// A default is given for a value: it is optional, and its type is known.
    pub fn field_default(&self, slot: Slot, name: &str, default: &Val) {
        if !matches!(default, Val::Nothing) {
            let what = if matches!(default, Val::Null) {
                "null"
            } else {
                "sure"
            };
            self.learned(what, slot, name);
        }
        if let Val::List(_) = default {
            let list = json!({"type": "array", "items": unknown_schema()});
            self.refine_unknown(slot, name, list);
        }
        let Some(mut schema) = scalar_schema(default).filter(|_| !default.is_nothing()) else {
            return;
        };
        if let (Some(map), Some(val)) = (schema.as_object_mut(), default.to_json()) {
            map.insert("default".to_owned(), val);
        }
        self.note(|r| {
            let known = r.reads.iter().find(|x| x.slot == slot && x.name == name);
            let plain = known.is_none_or(|k| {
                is_unknown_schema(&k.schema) || k.schema == json!({"type": "string"})
            });
            if plain {
                r.refine(slot, name, schema);
            }
        });
    }

    /// Something learned about a value that is read, while one operation is
    /// followed: "sure" that it is there, or "null" when it is not.
    pub fn learned(&self, what: &str, slot: Slot, name: &str) {
        self.shared
            .borrow_mut()
            .insert(format!("local:%{what}:{slot:?}:{name}"), Val::Bool(true));
    }

    /// Text of the request is turned into a number by the code: the value itself
    /// stays text.
    pub fn converted(&self, slot: Slot, name: &str) {
        let plain = self
            .records
            .borrow()
            .last()
            .and_then(|r| r.reads.iter().find(|x| x.slot == slot && x.name == name))
            .is_none_or(|r| r.schema == string_schema());
        if plain && slot != Slot::Body {
            self.learned("text", slot, name);
        }
    }

    /// The type a value from the path has when the framework gives it on as
    /// something else than text.
    pub fn given_as(&self, name: &str) -> Option<Value> {
        for key in ["local:%casts", "svelte:casts"] {
            let table = self.shared.borrow().get(key).cloned();
            if let Some(cast) = table.and_then(|t| t.entry(name)) {
                return Some(self.value_schema(&cast, 0));
            }
        }
        let shared = self.shared.borrow();
        let text = |key: &str| shared.get(key).and_then(Val::as_str).unwrap_or_default();
        let (file, path, family) = (
            text("local:%file"),
            text("local:%path"),
            text("local:%family"),
        );
        let rest = match family.as_str() {
            "adonis" => name == "*" || name == "wildcard",
            _ if file.contains(&format!("[...{name}]")) => {
                file.contains("/api/") && family == "express" || family == "next"
            }
            "express" => path.contains(&format!("*{name}")),
            _ => false,
        };
        rest.then(|| json!({"type": "array", "items": {"type": "string"}}))
    }

    /// What stands for a value the client did not send: null, or nothing at all.
    pub fn absent(&self, val: &Val) -> Option<Val> {
        let Some(Http::Field(slot, name)) = val.as_http() else {
            return None;
        };
        if *slot == Slot::Path {
            let paths = self.shared.borrow().get("local:%paths").cloned();
            let hole = if name == "*" {
                "{wildcard}".to_owned()
            } else {
                format!("{{{name}}}")
            };
            let some = paths.is_some_and(|p| {
                p.items()
                    .iter()
                    .any(|p| p.as_str().is_some_and(|p| !p.contains(&hole)))
            });
            let names = self.path_names();
            if names.is_empty() {
                return None;
            }
            // A handler of several routes: this one does not have it.
            let known =
                names.iter().any(|n| n == name) || name == "*" || name.parse::<u32>().is_ok();
            return (some || !known).then_some(Val::Nothing);
        }
        let marked = |what: &str| {
            self.shared
                .borrow()
                .contains_key(&format!("local:%{what}:{slot:?}:{name}"))
        };
        let given = self
            .records
            .borrow()
            .iter()
            .flat_map(|r| r.reads.iter())
            .any(|r| {
                r.slot == *slot
                    && r.name == *name
                    && (r.required || r.schema.get("default").is_some())
            });
        if given || marked("sure") {
            None
        } else if marked("null") {
            Some(Val::Null)
        } else {
            Some(Val::Nothing)
        }
    }

    /// The body as a whole, in one media type.
    fn whole_body(&self, mime: &str, schema: Value) {
        self.note(|r| r.body(mime, schema));
    }

    /// Text that is taken apart as JSON: the text of the body, or what was put
    /// together from its pieces.
    pub fn text_is_json(&self, text: Option<&Val>) -> bool {
        let whole = text
            .and_then(Val::as_call)
            .is_some_and(|(of, _, _)| of.ext_name().is_some_and(|(pkg, _)| pkg == "%body"));
        if whole {
            self.note(|r| r.bodies.retain(|b| b.mime != "text/plain"));
            return true;
        }
        let known = text.is_none_or(|t| t.as_http().is_some() || !matches!(t, Val::Sym(_)));
        let mut raw = false;
        self.note(|r| {
            raw = !known && r.body_raw && r.bodies.is_empty();
            if raw {
                r.body_raw = false;
            }
        });
        raw
    }

    /// A part of the request went somewhere it cannot be followed.
    pub fn whole_part(&self, what: &Http) {
        self.note(|r| match what {
            Http::Body => r.body_whole = true,
            Http::Form | Http::Files => r.form_whole = true,
            Http::Query => r.remark("The whole query is handed to other code."),
            Http::Request(_) | Http::Context(_) => r.lost = true,
            _ => {}
        });
    }

    /// A schema applies to a part of the request.
    pub fn check_part(&self, what: &Http, schema: Value, required: bool) {
        if is_unknown_schema(&schema) {
            self.whole_part(what);
            return;
        }
        let slot = match what {
            Http::Body => {
                self.note(|r| {
                    r.body(JSON, schema);
                    r.body_optional = !required;
                });
                return;
            }
            Http::Form => {
                let mime = if has_file(&self.settled(&schema)) {
                    "multipart/form-data"
                } else {
                    FORM
                };
                self.note(|r| r.body(mime, schema));
                return;
            }
            Http::Query => Slot::Query,
            Http::Params => Slot::Path,
            Http::Headers => Slot::Header,
            Http::Cookies => Slot::Cookie,
            Http::Field(slot, name) => {
                self.note(|r| {
                    r.read(*slot, name, schema.clone(), required);
                    r.refine(*slot, name, schema);
                });
                return;
            }
            _ => return,
        };
        let whole = self.settled(&schema);
        let needed: Vec<String> = whole
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let Some(props) = whole.get("properties").and_then(Value::as_object) else {
            // Several forms: every parameter of any of them.
            for key in ["anyOf", "allOf", "oneOf"] {
                for part in whole
                    .get(key)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.check_part(what, part.clone(), required);
                }
            }
            return;
        };
        for (name, schema) in props {
            let needed = needed.contains(name);
            let text = schema.get("description").and_then(Value::as_str);
            self.note(|r| {
                r.read(slot, name, schema.clone(), needed);
                r.refine(slot, name, schema.clone());
                if let (Some(text), Some(read)) = (
                    text,
                    r.reads
                        .iter_mut()
                        .find(|x| x.slot == slot && x.name == *name),
                ) {
                    read.description = Some(text.to_owned());
                }
            });
        }
    }

    /// The code declares the type of a part of the request or the reply.
    pub fn declare_part(&self, val: &Val, ty: &Ty) {
        let Some(what) = val.as_http().cloned() else {
            return;
        };
        match &what {
            Http::Request(_) | Http::Context(_) | Http::Response(_) => {
                self.declare_exchange(&what, ty, 0);
            }
            Http::User
            | Http::Session
            | Http::Next
            | Http::Method
            | Http::Url
            | Http::Path
            | Http::CookiePair
            | Http::CookieName
            | Http::CookieValue => {}
            Http::Field(slot, name) => {
                let schema = self.type_schema(ty);
                if !is_unknown_schema(&schema) {
                    self.note(|r| {
                        // A pipe or a check says more than a bare type does.
                        let closer = r.reads.iter().any(|x| {
                            x.slot == *slot && x.name == *name && says_more(&x.schema, &schema)
                        });
                        if !closer {
                            r.refine(*slot, name, schema);
                        }
                    });
                }
            }
            Http::Query | Http::Params | Http::Headers | Http::Cookies => {
                let slot = match what {
                    Http::Query => Slot::Query,
                    Http::Params => Slot::Path,
                    Http::Headers => Slot::Header,
                    _ => Slot::Cookie,
                };
                for (name, ty, optional) in self.type_fields(ty) {
                    let schema = self.type_schema(&ty);
                    self.note(|r| r.read(slot, &name, schema, !optional));
                }
            }
            Http::Body | Http::Form | Http::Files => {
                let schema = self.type_schema(ty);
                if !is_unknown_schema(&schema) {
                    self.check_part(&what, schema, true);
                }
            }
        }
    }

    /// Request<Params, Reply, Body, Query> and the like.
    fn declare_exchange(&self, what: &Http, ty: &Ty, depth: u32) {
        let Ty::Written { nd, module, binds } = ty else {
            return;
        };
        if depth > 5 {
            return;
        }
        let written = |nd: &Nd| Ty::Written {
            nd: nd.clone(),
            module: *module,
            binds: std::rc::Rc::clone(binds),
        };
        let args: Vec<Nd> = nd
            .field("type_arguments")
            .map(|a| a.kids())
            .unwrap_or_default();
        let fields = self.type_fields(ty);
        if !fields.is_empty() {
            self.declare_named(&fields);
            // The type an interface is built on may say more.
            let name = if nd.is("generic_type") {
                nd.field_text("name")
            } else {
                nd.text().to_owned()
            };
            let decl = self.module_at(*module).types.get(&name).cloned();
            if let Some(decl) = decl {
                for clause in decl.kids().iter().filter(|k| k.is("extends_type_clause")) {
                    for base in clause.kids() {
                        self.declare_exchange(what, &written(&base), depth + 1);
                    }
                }
            }
            return;
        }
        let Some(first) = args.first() else { return };
        if matches!(what, Http::Response(_)) {
            let schema = self.type_schema(&written(first));
            if !is_unknown_schema(&schema) {
                self.note(|r| r.expected = Some(schema));
            }
            return;
        }
        // Fastify and hapi name the parts.
        let parts = self.type_fields(&written(first));
        let named = parts.iter().any(|(n, _, _)| {
            matches!(
                n.as_str(),
                "Body" | "Querystring" | "Params" | "Headers" | "Payload" | "Query" | "Reply"
            )
        });
        if named {
            self.declare_named(&parts);
            return;
        }
        for (i, part) in [(0, Http::Params), (2, Http::Body), (3, Http::Query)] {
            if let Some(arg) = args.get(i) {
                self.declare_part(&Val::http(part), &written(arg));
            }
        }
        if let Some(reply) = args.get(1) {
            let schema = self.type_schema(&written(reply));
            if !is_unknown_schema(&schema) {
                self.note(|r| r.expected = Some(schema));
            }
        }
    }

    /// Parts of the request by the names frameworks give them in types.
    pub fn declare_named(&self, parts: &[(String, Ty, bool)]) {
        for (name, ty, _) in parts {
            let part = match name.as_str() {
                "Body" | "Payload" | "body" | "payload" => Http::Body,
                "Querystring" | "Query" | "query" => Http::Query,
                "Params" | "params" => Http::Params,
                "Headers" | "headers" => Http::Headers,
                "Cookies" | "cookies" => Http::Cookies,
                "Reply" => {
                    let schema = self.type_schema(ty);
                    if !is_unknown_schema(&schema) {
                        self.note(|r| r.expected = Some(schema));
                    }
                    continue;
                }
                _ => continue,
            };
            self.declare_part(&Val::http(part), ty);
        }
    }

    /// A field turned out to be an uploaded file.
    fn a_file(&self, slot: Slot, key: &str) {
        let several = self.records.borrow().last().is_some_and(|r| {
            r.reads.iter().any(|x| {
                x.slot == slot && x.name == key && x.schema.get("type") == Some(&json!("array"))
            })
        });
        if !several {
            self.refine_unknown(slot, key, json!({"type": "string", "format": "binary"}));
        }
        if slot == Slot::Body {
            self.shared
                .borrow_mut()
                .insert("local:%multipart".to_owned(), Val::Bool(true));
        }
    }

    fn local(&self, name: &str) -> Option<Val> {
        self.shared.borrow().get(&format!("local:{name}")).cloned()
    }

    pub fn set_local(&self, name: &str, val: Val) {
        if is_user_word(name) {
            self.note(|r| r.user_set = true);
        }
        self.shared
            .borrow_mut()
            .insert(format!("local:{name}"), val);
    }

    /// Something other code put on the request before.
    fn carried(&self, name: &str, at: Option<&Nd>) -> Val {
        if is_user_word(name) {
            self.note(|r| r.session = true);
            return match self.local(name) {
                Some(val) if !val.is_opaque() && !val.is_nothing() => val,
                _ => Val::http(Http::User),
            };
        }
        let own = || {
            self.shared
                .borrow()
                .get(&format!("own:request:{name}"))
                .cloned()
        };
        self.local(name)
            .or_else(|| own().filter(|v| !v.is_nothing() && !matches!(v, Val::Null)))
            .unwrap_or_else(|| Val::opaque(at))
    }

    /// Files below pages/api of Next.js get the parts of the path with the query.
    fn path_in_query(&self, name: &str) -> bool {
        let file = self
            .shared
            .borrow()
            .get("local:%file")
            .and_then(Val::as_str);
        file.is_some_and(|f| f.contains("pages/api/") && f.contains('['))
            && self.path_names().iter().any(|n| n == name)
    }

    pub fn http_get(&self, what: &Http, name: &str, at: Option<&Nd>) -> Val {
        match what {
            // Parts of the host the route asks for.
            Http::Request("subdomains") => Val::shaped(string_schema()),
            Http::Request("locals") => {
                if name == "params" {
                    return Val::http(Http::Params);
                }
                self.carried(name, at)
            }
            Http::Request(family) => match name {
                "query" | "querystring" => Val::http(Http::Query),
                "params" => Val::http(Http::Params),
                "headers" => Val::http(Http::Headers),
                "body" | "payload" => {
                    self.note(|r| r.body_seen = true);
                    Val::http(Http::Body)
                }
                "rawBody" => {
                    self.note(|r| r.body_raw = true);
                    self.note(|r| r.body_whole = true);
                    Val::opaque(at)
                }
                "cookies" | "signedCookies" => Val::http(Http::Cookies),
                "state" if *family == "hapi" => Val::http(Http::Cookies),
                "files" | "file" => {
                    self.note(|r| r.form_whole = true);
                    self.shared
                        .borrow_mut()
                        .insert("local:%multipart".to_owned(), Val::Bool(true));
                    Val::http(Http::Files)
                }
                "method" => Val::http(Http::Method),
                "originalUrl" | "path" | "pathname" | "routerPath" => Val::http(Http::Path),
                "url" if !matches!(*family, "fetch" | "hono" | "next") => Val::http(Http::Path),
                "url" | "nextUrl" | "href" | "URL" => Val::http(Http::Url),
                "session" => {
                    self.note(|r| r.session = true);
                    Val::http(Http::Session)
                }
                "req" | "raw" | "request" => Val::http(what.clone()),
                "res" | "response" => Val::http(Http::Response(family)),
                "locals" => Val::http(Http::Request("locals")),
                "ctx" => Val::http(Http::Context(family)),
                _ => self.carried(name, at),
            },
            Http::Context("execution") => Val::member(Val::http(what.clone()), name, at),
            Http::Context(family) => match name {
                "request" | "req" if matches!(*family, "elysia" | "svelte" | "remix") => {
                    Val::http(Http::Request("fetch"))
                }
                "request" | "req" => Val::http(Http::Request(family)),
                "response" | "res" => Val::http(Http::Response(family)),
                "set" if *family == "elysia" => Val::http(Http::Response("elysia")),
                "query" => Val::http(Http::Query),
                "params" => Val::http(Http::Params),
                "headers" | "header" => Val::http(Http::Headers),
                "cookies" | "cookie" => Val::http(Http::Cookies),
                "formData" if *family == "remix" => {
                    self.note(|r| r.form_whole = true);
                    Val::http(Http::Form)
                }
                "body" if *family == "elysia" => {
                    self.note(|r| r.body_seen = true);
                    Val::http(Http::Body)
                }
                "method" => Val::http(Http::Method),
                "path" | "originalUrl" => Val::http(Http::Path),
                "url" if *family == "koa" => Val::http(Http::Path),
                "url" | "href" | "URL" => Val::http(Http::Url),
                "route" if *family == "svelte" => {
                    let id = self.shared.borrow().get("svelte:route").cloned();
                    Val::map(vec![(
                        "id".to_owned(),
                        id.unwrap_or_else(|| Val::opaque(at)),
                    )])
                }
                "session" => {
                    self.note(|r| r.session = true);
                    Val::http(Http::Session)
                }
                "auth" => Val::http(Http::User),
                "subdomains" if *family == "adonis" => Val::http(Http::Request("subdomains")),
                "state" | "var" | "locals" | "context" | "store" => {
                    Val::http(Http::Request("locals"))
                }
                "node" => Val::http(Http::Context("node")),
                "bearer" => {
                    self.note(|r| r.scheme(Scheme::Bearer));
                    Val::http(Http::Field(Slot::Header, "authorization".to_owned()))
                }
                "ctx" => Val::http(what.clone()),
                // What @koa/multer puts there.
                "file" | "files" if *family == "koa" && self.local(name).is_none() => {
                    Val::http(Http::Files)
                }
                "status" | "error" | "redirect"
                    if *family == "elysia" && self.local(name).is_none() =>
                {
                    Val::member(Val::http(what.clone()), name, at)
                }
                _ => self.carried(name, at),
            },
            Http::Response(family) => match name {
                "locals" => Val::http(Http::Request("locals")),
                "req" | "request" => Val::http(Http::Request(family)),
                "raw" => Val::http(what.clone()),
                _ => Val::member(Val::http(what.clone()), name, at),
            },
            Http::Query if self.path_in_query(name) => self.field(Slot::Path, name),
            Http::Query => self.field(Slot::Query, name),
            Http::Params => self.field(Slot::Path, name),
            Http::Headers => self.field(Slot::Header, name),
            Http::Cookies => self.field(Slot::Cookie, name),
            Http::Body => self.field(Slot::Body, name),
            Http::Form => self.field(Slot::Form, name),
            Http::Files => {
                if let Some(val) = file_word(name) {
                    return val;
                }
                if name.parse::<usize>().is_ok() || name == "file" {
                    return Val::http(Http::Files);
                }
                if name == "fields" {
                    return Val::http(Http::Form);
                }
                self.note(|r| {
                    r.read(
                        Slot::Form,
                        name,
                        json!({"type": "string", "format": "binary"}),
                        false,
                    );
                });
                Val::http(Http::Field(Slot::Form, name.to_owned()))
            }
            Http::Session | Http::User => {
                self.note(|r| r.session = true);
                Val::opaque(at)
            }
            Http::Url => match name {
                "searchParams" | "query" => Val::http(Http::Query),
                "pathname" | "path" => Val::http(Http::Path),
                "origin" | "host" | "hostname" | "href" | "search" | "protocol" => {
                    Val::shaped(string_schema())
                }
                _ => Val::opaque(at),
            },
            Http::Path if name == "length" => Js::whole_number(),
            Http::Field(_, _) if name == "value" => Val::http(what.clone()),
            Http::Field(slot @ (Slot::Form | Slot::Body), key) => {
                let sure = *slot == Slot::Form
                    || matches!(
                        name,
                        "filename" | "hapi" | "originalFilename" | "mimetype" | "originalname"
                    );
                // Several files of one name, or all that hapi says about one.
                if sure && (name.parse::<usize>().is_ok() || name == "hapi") {
                    return Val::http(what.clone());
                }
                match file_word(name).filter(|_| sure) {
                    Some(val) => {
                        self.a_file(*slot, key);
                        val
                    }
                    None => Val::opaque(at),
                }
            }
            _ => Val::opaque(at),
        }
    }

    pub fn http_set(&self, what: &Http, name: &str, val: Val, _at: Option<&Nd>) {
        match what {
            Http::Context("koa") | Http::Response("koa") => match name {
                "body" => {
                    let (mime, schema) = self.sent(&val);
                    let mime = self.current_mime().or(mime);
                    self.note(|r| {
                        r.amend(None, Some((mime, schema)));
                    });
                }
                "status" => {
                    let status = val.as_int();
                    self.note(|r| {
                        r.status_open = status.is_none();
                        r.amend(status, None);
                    });
                }
                "type" => {
                    let mime = val.as_str().map(|m| full_mime(&m));
                    self.note(|r| r.mime = mime);
                }
                _ => self.set_local(name, val),
            },
            Http::Response(_) => match name {
                "statusCode" | "status" => self.set_status(&val),
                "redirect" => {
                    let status = self.current_status().or(Some(302));
                    self.redirected(status);
                }
                _ => {
                    let low = name.to_ascii_lowercase();
                    if low.ends_with("content-type") || low == "contenttype" {
                        let mime = val.as_str().map(|m| full_mime(&m));
                        self.note(|r| r.mime = mime);
                    }
                }
            },
            Http::Request(_) | Http::Context(_) => {
                self.set_local(name.trim_start_matches("state."), val);
            }
            Http::Session if is_user_word(name) => {
                self.note(|r| r.user_set = true);
            }
            _ => {}
        }
    }

    /// Answer with a redirect; most frameworks put a few words in its body.
    fn redirected(&self, status: Option<i64>) {
        let family = self.family_now();
        let mime = match family.as_str() {
            "express" | "adonis" => Some("text/plain"),
            "koa" | "nitro" => Some("text/html"),
            _ => None,
        };
        let (mime, schema) = match (mime, family.as_str()) {
            (Some(mime), _) => (Some(mime.to_owned()), Some(string_schema())),
            // Restify writes out that there is nothing.
            (None, "restify") => (Some(JSON.to_owned()), Some(json!({"nullable": true}))),
            _ => (None, None),
        };
        if family == "koa" {
            self.note(|r| r.amend(status, Some((mime, schema))));
        } else {
            self.note(|r| r.reply(status, mime, schema));
        }
    }

    fn current_status(&self) -> Option<i64> {
        self.records.borrow().last().and_then(|r| r.status)
    }

    pub fn current_mime(&self) -> Option<String> {
        self.records.borrow().last().and_then(|r| r.mime.clone())
    }

    fn set_status(&self, val: &Val) {
        let statuses: Vec<i64> = match val {
            Val::OneOf(all) => all.iter().filter_map(Val::as_int).collect(),
            other => other.as_int().into_iter().collect(),
        };
        self.note(|r| {
            r.status = statuses.first().copied();
            r.status_open = statuses.is_empty();
            // Each of several possible statuses is answered.
            for status in statuses.iter().skip(1) {
                r.reply(Some(*status), None, Some(unknown_schema()));
            }
        });
    }

    /// Media type and schema of a value that is sent.
    pub fn sent(&self, val: &Val) -> (Option<String>, Option<Value>) {
        if val.is_nothing() {
            return (None, None);
        }
        let schema = self.schema_of(val);
        let text = matches!(val, Val::Str(_)) || schema.get("type") == Some(&json!("string"));
        let mime = if is_unknown_schema(&schema) {
            None
        } else if text {
            // Some frameworks take a string for a page.
            let page = matches!(self.family_now().as_str(), "hapi" | "nitro")
                || self.shared.borrow().contains_key("local:%pages");
            Some(if page { "text/html" } else { "text/plain" })
        } else {
            Some(JSON)
        };
        (mime.map(str::to_owned), Some(schema))
    }

    /// Answer with a value in the current status.
    fn answer(&self, val: Option<&Val>, mime: Option<&str>) {
        let (status, open, set_mime, expected) = {
            let records = self.records.borrow();
            let Some(r) = records.last() else { return };
            (r.status, r.status_open, r.mime.clone(), r.expected.clone())
        };
        let (own, mut schema) = match val {
            Some(val) => self.sent(val),
            None => (None, None),
        };
        // The declared reply speaks for successful answers.
        let success = status.is_none_or(|s| (200..300).contains(&s));
        if let (Some(expected), true, Some(_)) = (expected, success, &schema) {
            schema = Some(expected);
        }
        let mime = set_mime.or_else(|| mime.map(str::to_owned)).or(own);
        let status = if open {
            None
        } else {
            Some(status.unwrap_or(200))
        };
        self.note(|r| {
            r.reply(status, mime.filter(|_| schema.is_some()), schema);
        });
    }

    pub fn http_call(&self, what: &Http, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        // A method the program gave the request or the answer itself.
        let own = match what {
            Http::Request("hapi" | "fastify") => Some("request"),
            Http::Response("hapi" | "fastify") => Some("reply"),
            _ => None,
        };
        if let Some(side) = own {
            let own = self
                .shared
                .borrow()
                .get(&format!("own:{side}:{name}"))
                .cloned();
            if let Some(Val::Func(func)) = own {
                return self.call_func(&func, args, Some(Val::http(what.clone())), at);
            }
        }
        let first = args.first();
        let word = first.and_then(Val::as_str);
        match what {
            Http::Next => {
                if first.is_none_or(Val::is_nothing) || word.is_some() {
                    self.goes_on();
                }
                match first {
                    // next('route') goes on; next(error) does not.
                    Some(val) if !val.is_nothing() && word.is_none() => self.thrown(val),
                    None => {
                        for one in self.trying.borrow_mut().iter_mut() {
                            one.goes_on = true;
                        }
                    }
                    _ => {}
                }
                Val::Nothing
            }
            Http::Request(_) => self.request_method(what, name, args, at),
            Http::Context(family) => self.context_method(what, family, name, args, at),
            Http::Response(family) => self.response_method(what, family, name, args),
            Http::Query | Http::Headers | Http::Cookies | Http::Form | Http::Params => {
                let slot = match what {
                    Http::Query => Slot::Query,
                    Http::Headers => Slot::Header,
                    Http::Cookies => Slot::Cookie,
                    Http::Form => Slot::Form,
                    _ => Slot::Path,
                };
                match (name, word) {
                    ("has", Some(key)) => {
                        self.field(slot, &key);
                        Js::boolean()
                    }
                    ("get" | "getSignedCookie" | "unsign", Some(key)) => {
                        if slot != Slot::Cookie {
                            self.learned("null", slot, &key);
                        }
                        self.field(slot, &key)
                    }
                    ("getAll", Some(key)) => {
                        self.field(slot, &key);
                        self.note(|r| {
                            r.refine(
                                slot,
                                &key,
                                json!({"type": "array", "items": {"type": "string"}}),
                            );
                        });
                        Val::shaped(json!({"type": "array", "items": {"type": "string"}}))
                    }
                    ("set" | "delete" | "remove" | "append", _) => Val::Nothing,
                    ("get" | "getAll" | "toString" | "entries" | "forEach" | "keys", _) => {
                        self.whole_part(what);
                        Val::opaque(at)
                    }
                    _ => {
                        self.outside(&args);
                        Val::opaque(at)
                    }
                }
            }
            Http::User => {
                self.note(|r| r.session = true);
                match name {
                    "use" => {
                        self.set_local("%guard", args.first().cloned().unwrap_or(Val::Nothing));
                        Val::http(Http::User)
                    }
                    "authenticate" | "authenticateUsing" => {
                        let named = args
                            .first()
                            .cloned()
                            .or_else(|| self.local("%guard"))
                            .unwrap_or(Val::Nothing);
                        let schemes = self.adonis_schemes(&named);
                        self.note(|r| {
                            for scheme in schemes {
                                r.scheme(scheme);
                            }
                            r.denies = true;
                            r.reply(Some(401), None, Some(unknown_schema()));
                        });
                        Val::http(Http::User)
                    }
                    _ => Val::opaque(at),
                }
            }
            Http::Session => {
                self.note(|r| r.session = true);
                Val::opaque(at)
            }
            Http::Method => match (name, self.method_now()) {
                ("toLowerCase" | "toUpperCase" | "", _) => Val::http(Http::Method),
                (_, Some(now)) => self.builtin_method(&Val::str(now), name, args, at),
                _ => Val::http(Http::Method),
            },
            Http::Path => match name {
                // Restify's path() is a function.
                "" => Val::http(Http::Path),
                _ => self.path_method(name, &args, at),
            },
            Http::CookiePair => self.pair_method(name, &args),
            Http::CookieName | Http::CookieValue => match name {
                "trim" | "trimStart" | "trimEnd" | "toString" | "toLowerCase" => {
                    Val::http(what.clone())
                }
                _ => Val::shaped(string_schema()),
            },
            Http::Url if matches!(name, "toString" | "") => Val::shaped(string_schema()),
            Http::Files if name == "map" => match args.first() {
                Some(run) if run.is_callable() => {
                    let one = self.call_val(run, vec![Val::http(Http::Files)], at);
                    Val::list(vec![one])
                }
                _ => Val::opaque(at),
            },
            Http::Field(slot, key) => self.field_method(*slot, key, name, &args, at),
            Http::Body => {
                self.note(|r| r.body_whole = true);
                self.outside(&args);
                Val::opaque(at)
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// The cookies a pattern or a text such as theme= stands for.
    pub fn cookie_in(&self, text: &str) {
        let named = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
        for (at, _) in text.match_indices('=') {
            // (?=...) is not a name.
            if text[..at].ends_with('?') {
                continue;
            }
            let start = text[..at].rfind(|c: char| !named(c)).map_or(0, |i| i + 1);
            let name = &text[start..at];
            let name = if text[..start].ends_with('\\') {
                &name[1.min(name.len())..]
            } else {
                name
            };
            if !name.is_empty() {
                self.field(Slot::Cookie, name);
            }
        }
    }

    /// One of the pairs the Cookie header is made of.
    fn pair_method(&self, name: &str, args: &[Val]) -> Val {
        match name {
            "trim" | "trimStart" | "trimEnd" => Val::http(Http::CookiePair),
            "split" => Val::list(vec![
                Val::http(Http::CookieName),
                Val::http(Http::CookieValue),
            ]),
            "startsWith" | "includes" | "match" | "indexOf" => {
                match args.first() {
                    Some(Val::Regex(rule)) => self.cookie_in(rule),
                    Some(Val::Str(text)) => self.cookie_in(text),
                    _ => {}
                }
                if name == "match" {
                    Val::list(vec![Val::shaped(string_schema()); 2])
                } else {
                    Js::boolean()
                }
            }
            _ => Val::shaped(string_schema()),
        }
    }

    /// Methods of one value: they can tell which login a header carries.
    fn field_method(
        &self,
        slot: Slot,
        key: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Val {
        if slot == Slot::Header && key.eq_ignore_ascii_case("cookie") {
            match (name, args.first()) {
                ("split", _) => return Val::list(vec![Val::http(Http::CookiePair)]),
                ("match" | "matchAll", Some(Val::Regex(rule) | Val::Str(rule))) => {
                    self.cookie_in(rule);
                    return Val::opaque(at);
                }
                ("includes" | "indexOf" | "startsWith", Some(Val::Str(text))) => {
                    self.cookie_in(text)
                }
                _ => {}
            }
        }
        if slot == Slot::Header && key.eq_ignore_ascii_case("authorization") {
            let texts: Vec<String> = args
                .iter()
                .filter_map(|a| match a {
                    Val::Regex(r) => Some(r.to_string()),
                    other => other.display(),
                })
                .collect();
            let all = texts.join(" ").to_lowercase();
            let cut = matches!(name, "slice" | "substring" | "substr");
            if all.contains("bearer") || cut && all.starts_with('7') {
                self.note(|r| r.scheme(Scheme::Bearer));
            } else if all.contains("basic") || cut && all.starts_with('6') {
                self.note(|r| r.scheme(Scheme::Basic));
            } else if name == "split" && texts.first().is_some_and(|t| t == " " || t == "\\s+") {
                self.shared
                    .borrow_mut()
                    .insert("local:%split".to_owned(), Val::Bool(true));
            }
        }
        if matches!(
            name,
            "trim"
                | "toLowerCase"
                | "toUpperCase"
                | "startsWith"
                | "endsWith"
                | "split"
                | "replace"
                | "match"
                | "trimStart"
                | "trimEnd"
                | "substring"
                | "charAt"
        ) {
            self.refine_unknown(slot, key, string_schema());
        }
        if slot == Slot::Form
            && matches!(name, "arrayBuffer" | "stream" | "text" | "bytes" | "slice")
        {
            self.a_file(slot, key);
        }
        if matches!(name, "map" | "forEach" | "some" | "every" | "reduce") {
            let list = json!({"type": "array", "items": unknown_schema()});
            self.refine_unknown(slot, key, list);
        }
        match name {
            "toString" | "trim" | "toLowerCase" | "toUpperCase" | "normalize" => {
                Val::http(Http::Field(slot, key.to_owned()))
            }
            "split" => Val::shaped(json!({"type": "array", "items": {"type": "string"}})),
            "startsWith" | "endsWith" | "includes" | "test" => Js::boolean(),
            "map" | "forEach" | "filter" | "some" | "every" => {
                self.outside(args);
                Val::opaque(at)
            }
            "slice" | "substring" | "substr" | "replace" => Val::shaped(string_schema()),
            _ => Val::opaque(at),
        }
    }

    /// Where a value comes from that may be in the body or in the query.
    fn given_in(&self) -> Slot {
        match self.method.borrow().as_deref() {
            Some("GET" | "HEAD") => Slot::Query,
            _ => Slot::Body,
        }
    }

    fn request_method(&self, what: &Http, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        let word = args.first().and_then(Val::as_str);
        let default = args.get(1).cloned();
        let read = |slot: Slot, key: &str| {
            let val = self.field(slot, key);
            if let Some(default) = &default {
                self.field_default(slot, key, default);
            }
            val
        };
        match (name, &word) {
            ("get" | "header", Some(key)) => read(Slot::Header, key),
            ("header" | "headers", None) => Val::http(Http::Headers),
            ("param", Some(key)) => read(Slot::Path, key),
            ("param" | "params", None) => Val::http(Http::Params),
            ("query", Some(key)) => read(Slot::Query, key),
            ("query" | "qs" | "getQuery", None) => Val::http(Http::Query),
            ("method", None) => Val::http(Http::Method),
            ("url", None) => Val::http(Http::Path),
            ("queries", Some(key)) => {
                self.field(Slot::Query, key);
                let list = json!({"type": "array", "items": {"type": "string"}});
                self.note(|r| r.refine(Slot::Query, key, list.clone()));
                Val::shaped(list)
            }
            ("cookie" | "plainCookie" | "encryptedCookie", Some(key)) => read(Slot::Cookie, key),
            ("json", _) => {
                self.note(|r| r.body_whole = true);
                Val::http(Http::Body)
            }
            ("body" | "all" | "raw", _) => {
                self.note(|r| r.body_whole = true);
                Val::http(Http::Body)
            }
            ("text", _) => {
                self.whole_body("text/plain", string_schema());
                Val::body_text()
            }
            ("arrayBuffer" | "blob" | "bytes" | "buffer", _) => {
                self.whole_body(
                    "application/octet-stream",
                    json!({"type": "string", "format": "binary"}),
                );
                Val::opaque(at)
            }
            ("formData" | "parseBody", _) => {
                self.note(|r| r.form_whole = true);
                Val::http(Http::Form)
            }
            ("input", Some(key)) => read(self.given_in(), key),
            ("only", _) => {
                let slot = self.given_in();
                let names: Vec<String> = args
                    .iter()
                    .flat_map(Val::items)
                    .filter_map(|v| v.as_str())
                    .collect();
                Val::map(
                    names
                        .into_iter()
                        .map(|n| (n.clone(), self.field(slot, &n)))
                        .collect(),
                )
            }
            ("except", _) => {
                self.note(|r| r.body_whole = true);
                Val::opaque(at)
            }
            ("file" | "files", Some(key)) => {
                let one = json!({"type": "string", "format": "binary"});
                let schema = if name == "files" {
                    json!({"type": "array", "items": one})
                } else {
                    one
                };
                self.note(|r| r.read(Slot::Form, key, schema, false));
                if self.family_now() == "adonis" {
                    // The other fields come in the same form.
                    self.shared
                        .borrow_mut()
                        .insert("local:%multipart".to_owned(), Val::Bool(true));
                    let mut file = vec![("size".to_owned(), Js::whole_number())];
                    for word in [
                        "clientName",
                        "extname",
                        "type",
                        "subtype",
                        "fieldName",
                        "tmpPath",
                    ] {
                        file.push((word.to_owned(), Val::shaped(string_schema())));
                    }
                    let file = Val::map(file);
                    return if name == "files" {
                        Val::list(vec![file])
                    } else {
                        file
                    };
                }
                Val::opaque(at)
            }
            ("file" | "files" | "parts" | "multipart" | "saveRequestFiles", None) => {
                self.note(|r| {
                    r.form_whole = true;
                    r.body("multipart/form-data", unknown_schema());
                });
                Val::http(Http::Files)
            }
            ("valid", Some(target)) => self
                .shared
                .borrow()
                .get(&format!("local:valid:{target}"))
                .cloned()
                .unwrap_or_else(|| {
                    Val::http(match target.as_str() {
                        "json" => Http::Body,
                        "form" => Http::Form,
                        "query" => Http::Query,
                        "param" => Http::Params,
                        "header" => Http::Headers,
                        _ => Http::Cookies,
                    })
                }),
            ("validateUsing" | "validate", _) => self.adonis_validate(args.first(), at),
            ("jwtVerify", _) => {
                let schemes = self.jwt_places();
                self.note(|r| {
                    for scheme in schemes {
                        r.scheme(scheme);
                    }
                    r.denies = true;
                    r.user_set = true;
                });
                self.failed(401);
                Val::http(Http::User)
            }
            ("isAuthenticated" | "isUnauthenticated", _) => {
                self.note(|r| r.session = true);
                Js::boolean()
            }
            ("clone", _) => Val::http(what.clone()),
            ("on" | "once" | "addListener", Some(event)) => {
                if event == "data" {
                    self.note(|r| r.body_raw = true);
                    self.note(|r| r.body_whole = true);
                }
                self.outside(&args[1..]);
                Val::http(what.clone())
            }
            ("pipe" | "getReader", _) => {
                self.note(|r| r.body_raw = true);
                self.note(|r| r.body_whole = true);
                Val::opaque(at)
            }
            _ => {
                self.outside(&args);
                match self.local(name) {
                    Some(val) if val.is_callable() => self.call_val(&val, args, at),
                    _ => Val::opaque(at),
                }
            }
        }
    }

    /// Where @fastify/jwt looks for the token.
    fn jwt_places(&self) -> Vec<Scheme> {
        let cookie = self
            .shared
            .borrow()
            .get("fastify:jwt:cookie")
            .and_then(Val::as_str);
        let mut out = vec![Scheme::Bearer];
        if let Some(name) = cookie {
            out.push(Scheme::Cookie(name));
        }
        out
    }

    /// A Vine validator covers the body, and by name other parts.
    fn adonis_validate(&self, validator: Option<&Val>, at: Option<&Nd>) -> Val {
        let found = validator.and_then(|v| {
            let v = v.entry("schema").unwrap_or_else(|| v.clone());
            let v = match &v {
                // A validator class of version 5.
                Val::Class(class) => {
                    let made = self.instance(class, vec![Val::opaque(None)], None);
                    made.entry("schema")?
                }
                other => other.clone(),
            };
            self.built_schema(&v)
        });
        let Some((schema, _)) = found else {
            self.note(|r| r.body_whole = true);
            return Val::opaque(at);
        };
        let mut whole = self.settled(&schema);
        if let Some(props) = whole.get_mut("properties").and_then(Value::as_object_mut) {
            for (key, part) in [
                ("params", Http::Params),
                ("headers", Http::Headers),
                ("cookies", Http::Cookies),
            ] {
                if let Some(inner) = props.shift_remove(key) {
                    self.check_part(&part, inner, true);
                }
            }
            if let Some(required) = whole.get_mut("required").and_then(Value::as_array_mut) {
                required.retain(|r| !matches!(r.as_str(), Some("params" | "headers" | "cookies")));
            }
        }
        let empty = whole
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(serde_json::Map::is_empty);
        if !empty {
            // On a GET the same validator reads the query.
            let get = matches!(self.method.borrow().as_deref(), Some("GET" | "HEAD"));
            let part = if get { Http::Query } else { Http::Body };
            self.check_part(&part, whole, true);
        }
        Val::shaped(schema)
    }

    fn context_method(
        &self,
        what: &Http,
        family: &'static str,
        name: &str,
        args: Vec<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let first = args.first();
        let done = || Val::http(Http::Response(family));
        match (family, name) {
            // Nest's ExecutionContext and the GraphQL one made from it.
            ("execution", "getRequest") => Val::http(Http::Request("express")),
            ("execution", "getResponse") => Val::http(Http::Response("express")),
            ("execution", "switchToHttp") => Val::http(what.clone()),
            ("execution", "getType") => Val::str("http"),
            ("execution", _) => Val::opaque(at),
            ("koa", "throw") | ("koa", "assert") => {
                let status = args.iter().find_map(Val::as_int).unwrap_or(500);
                let err = Val::ext("http-errors", &["createError"]);
                let status = Val::Num(status as f64);
                self.raised(&Val::call(err, vec![status], Vec::new(), None));
                Val::Nothing
            }
            ("koa", "redirect") => {
                self.sent_to(first);
                let set = self.records.borrow().last().and_then(|r| {
                    r.open
                        .and_then(|at| r.replies.get(at))
                        .and_then(|r| r.status)
                });
                let status = set.filter(|s| (300..400).contains(s));
                self.redirected(Some(status.unwrap_or(302)));
                Val::Nothing
            }
            ("koa", "get") => match first.and_then(Val::as_str) {
                Some(key) => self.field(Slot::Header, &key),
                None => Val::opaque(at),
            },
            ("koa", "isAuthenticated" | "isUnauthenticated") => {
                self.note(|r| r.session = true);
                Js::boolean()
            }
            ("hono", "get") => match first.and_then(Val::as_str) {
                Some(key) => self.carried(&key, at),
                None => Val::opaque(at),
            },
            ("hono", "set") => {
                if let (Some(key), Some(val)) = (first.and_then(Val::as_str), args.get(1)) {
                    self.set_local(&key, val.clone());
                }
                Val::Nothing
            }
            ("hono", "status") => {
                self.set_status(first.unwrap_or(&Val::Nothing));
                Val::Nothing
            }
            ("hono", "header") => {
                self.header_set(&args);
                Val::Nothing
            }
            ("hono", "json" | "text" | "html" | "body" | "newResponse") => {
                if let Some(status) = args.get(1) {
                    let status = status.entry("status").unwrap_or_else(|| status.clone());
                    if !matches!(status, Val::Map(_)) {
                        self.set_status(&status);
                    }
                }
                let headers = args
                    .get(2)
                    .or_else(|| args.get(1)?.entry("headers").as_ref().map(|_| &args[1]));
                let own = headers.and_then(|h| {
                    h.entry("headers")
                        .unwrap_or_else(|| h.clone())
                        .entries()
                        .into_iter()
                        .find_map(|(key, val)| {
                            key.eq_ignore_ascii_case("content-type")
                                .then(|| val.as_str())?
                        })
                });
                let mime = match name {
                    _ if own.is_some() => own.as_deref(),
                    "json" => Some(JSON),
                    "text" => Some("text/plain"),
                    "html" => Some("text/html"),
                    _ if first.is_some_and(|f| self.sent(f).0.as_deref() == Some("text/plain")) => {
                        Some("text/plain")
                    }
                    _ if first.is_none_or(Val::is_nothing)
                        || first.is_some_and(|f| matches!(f, Val::Null)) =>
                    {
                        None
                    }
                    _ => Some(self.bare_mime(at)),
                };
                self.answer(first, mime);
                self.note(|r| {
                    r.status = None;
                    r.status_open = false;
                });
                done()
            }
            ("hono" | "elysia", "redirect") => {
                let status = args.get(1).and_then(Val::as_int).unwrap_or(302);
                self.sent_to(first);
                self.note(|r| r.reply(Some(status), None, None));
                done()
            }
            ("hono", "notFound") => {
                self.missing(404);
                done()
            }
            ("hono", "render") => {
                self.answer(Some(&Val::str("")), Some("text/html"));
                done()
            }
            ("elysia", "status" | "error") => {
                let status = first.and_then(|f| f.as_int().or_else(|| status_word(&f.as_str()?)));
                let (mime, schema) = match args.get(1) {
                    Some(val) => self.sent(val),
                    None if matches!(status, Some(204 | 205 | 304)) => (None, None),
                    None => (Some("text/plain".to_owned()), Some(string_schema())),
                };
                self.note(|r| r.reply(status, mime, schema));
                done()
            }
            ("adonis", _) => self.request_method(&Http::Request("adonis"), name, args, at),
            // Remix 3 keeps things under keys instead of names.
            ("remix", "get" | "has" | "set") => {
                let Some(key) = first else {
                    return Val::opaque(at);
                };
                let word = key.ext_name().map(|(_, n)| n);
                let own = match word.as_deref() {
                    Some("FormData") => {
                        self.note(|r| r.form_whole = true);
                        Some(Val::http(Http::Form))
                    }
                    Some("Session") => {
                        self.note(|r| r.session = true);
                        Some(Val::http(Http::Session))
                    }
                    Some("Auth") => {
                        self.note(|r| r.session = true);
                        Some(Val::http(Http::User))
                    }
                    _ => None,
                };
                let place = format!("%key:{}", key.address());
                match (name, own) {
                    ("has", _) => Js::boolean(),
                    ("get", Some(val)) => val,
                    ("get", None) => self
                        .local(&place)
                        .or_else(|| key.as_call()?.1.first().cloned())
                        .unwrap_or_else(|| Val::opaque(at)),
                    _ => {
                        if let Some(val) = args.get(1) {
                            self.set_local(&place, val.clone());
                        }
                        Val::Nothing
                    }
                }
            }
            (_, "json" | "text" | "formData") if family == "node" => {
                self.request_method(what, name, args, at)
            }
            (_, "set" | "append" | "type" | "header") => {
                self.header_set(&args);
                Val::http(what.clone())
            }
            _ => match self.local(name) {
                Some(val) if val.is_callable() => self.call_val(&val, args, at),
                _ => {
                    self.outside(&args);
                    Val::opaque(at)
                }
            },
        }
    }

    /// A header is set; the content type decides about the reply.
    fn header_set(&self, args: &[Val]) {
        let mut pairs: Vec<(String, Val)> = Vec::new();
        match (args.first(), args.get(1)) {
            (Some(Val::Str(key)), Some(val)) => pairs.push((key.to_string(), val.clone())),
            (Some(map @ Val::Map(_)), _) => pairs = map.entries(),
            _ => {}
        }
        for (key, val) in pairs {
            if key.eq_ignore_ascii_case("content-type") {
                let mime = val.as_str().map(|m| full_mime(&m));
                self.note(|r| r.mime = mime);
            }
        }
    }

    fn response_method(
        &self,
        what: &Http,
        family: &'static str,
        name: &str,
        args: Vec<Val>,
    ) -> Val {
        let me = || Val::http(what.clone());
        let first = args.first();
        match name {
            "status" | "code" | "setStatus" | "safeStatus" => {
                self.set_status(first.unwrap_or(&Val::Nothing));
                me()
            }
            "writeHead" => {
                self.set_status(first.unwrap_or(&Val::Nothing));
                for arg in &args[1..] {
                    self.header_set(std::slice::from_ref(arg));
                }
                me()
            }
            "sendStatus" => {
                let status = first.and_then(Val::as_int);
                self.note(|r| {
                    let empty = matches!(status, Some(204 | 304));
                    r.reply(
                        status,
                        (!empty).then(|| "text/plain".to_owned()),
                        (!empty).then(string_schema),
                    );
                });
                me()
            }
            "type" | "contentType" | "mime" => {
                let mime = first.and_then(Val::as_str).map(|m| full_mime(&m));
                self.note(|r| r.mime = mime);
                me()
            }
            "header" | "set" | "setHeader" | "append" | "headers" => {
                self.header_set(&args);
                me()
            }
            "response" if family == "hapi" => reply_map(first.cloned(), None, None),
            "json" | "jsonp" | "send" | "end" | "sendRaw" | "write" | "html" | "xml" | "stream" => {
                const WRITTEN: &str = "local:%written";
                if let (true, Some(headers @ Val::Map(_))) = (family == "restify", args.get(2)) {
                    self.header_set(std::slice::from_ref(headers));
                }
                if name == "write" {
                    let text = first.cloned().unwrap_or(Val::Nothing);
                    self.shared.borrow_mut().insert(WRITTEN.to_owned(), text);
                    return me();
                }
                // What was written piece by piece is the body.
                let written = self.shared.borrow().get(WRITTEN).cloned();
                // send(201, body), json(201, body) and the old json(body, 201)
                let (mut status, mut body) = (None, first);
                if let Some(code) = first.and_then(Val::as_int) {
                    if args.len() > 1 || name == "send" && matches!(family, "express" | "restify") {
                        status = Some(code);
                        body = args.get(1);
                    }
                } else if let Some(code) = args.get(1).and_then(Val::as_int) {
                    if family == "express" {
                        status = Some(code);
                    }
                }
                if let Some(code) = status {
                    self.set_status(&Val::Num(code as f64));
                }
                if body.is_some_and(Val::is_callable) {
                    body = None;
                }
                if name == "end" {
                    body = body.or(written.as_ref());
                }
                let is_text =
                    body.is_some_and(|b| matches!(self.sent(b).0.as_deref(), Some("text/plain")));
                let mime = match name {
                    "json" | "jsonp" => Some(JSON),
                    "html" => Some("text/html"),
                    "xml" => Some("application/xml"),
                    "send" if is_text && family == "express" => Some("text/html"),
                    _ => None,
                };
                // Restify's send(err) answers with the error.
                if let Some(val) = body {
                    if self.error_status(val).is_some() {
                        self.thrown(val);
                        return me();
                    }
                }
                self.answer(body, mime);
                me()
            }
            "render" | "view" | "viewAsync" => {
                self.answer(Some(&Val::str("")), Some("text/html"));
                me()
            }
            "sendFile" | "sendfile" | "download" | "file" | "attachment" | "streamDownload" => {
                if name == "attachment" && family != "adonis" {
                    return me();
                }
                let mime = args.first().and_then(Val::as_str).and_then(|p| mime_of(&p));
                let mime = mime.unwrap_or("application/octet-stream");
                let schema = if mime.starts_with("text/") {
                    string_schema()
                } else {
                    json!({"type": "string", "format": "binary"})
                };
                self.answer(Some(&Val::shaped(schema)), Some(mime));
                me()
            }
            "redirect" => {
                self.sent_to(args.iter().find(|a| a.as_int().is_none()));
                let status = args.iter().find_map(Val::as_int);
                let set = self.current_status().filter(|s| (300..400).contains(s));
                let status = status.or(set).unwrap_or(302);
                if family == "hapi" {
                    // Later calls may still change the status.
                    return redirect_map(Val::Num(status as f64));
                }
                self.redirected(Some(status));
                me()
            }
            "format" => {
                if let Some(Val::Map(map)) = first {
                    let all: Vec<Val> = map.items.borrow().iter().map(|(_, v)| v.clone()).collect();
                    self.outside(&all);
                }
                me()
            }
            "abort" | "abortIf" | "abortUnless" => {
                let status = args.iter().skip(1).find_map(Val::as_int).unwrap_or(400);
                self.note(|r| r.reply(Some(status), None, Some(unknown_schema())));
                me()
            }
            "callNotFound" => {
                self.missing(404);
                me()
            }
            "pipe" | "on" | "once" => {
                self.outside(&args);
                me()
            }
            _ => {
                // reply.notFound(), response.created(order)
                if matches!(family, "adonis" | "fastify" | "hapi" | "express") {
                    if let Some(status) = status_word(name) {
                        let (mime, schema) = match first {
                            Some(val) if family == "adonis" => self.sent(val),
                            _ if status >= 400 => (None, Some(unknown_schema())),
                            _ => (None, None),
                        };
                        self.note(|r| r.reply(Some(status), mime, schema));
                        return me();
                    }
                }
                self.outside(&args);
                me()
            }
        }
    }

    /// Calls on a reply that is still being put together.
    pub fn reply_method(&self, reply: &Val, name: &str, args: Vec<Val>, _at: Option<&Nd>) -> Val {
        let Val::Map(map) = reply else {
            return reply.clone();
        };
        match name {
            "code" | "status" => {
                map.set("status", args.into_iter().next().unwrap_or(Val::Nothing));
            }
            "type" => map.set("mime", args.into_iter().next().unwrap_or(Val::Nothing)),
            "header" => {
                if let (Some(Val::Str(key)), Some(val)) = (args.first(), args.get(1)) {
                    if key.eq_ignore_ascii_case("content-type") {
                        map.set("mime", val.clone());
                    }
                }
            }
            "created" => map.set("status", Val::Num(201.0)),
            "redirect" => map.set("status", Val::Num(302.0)),
            // Hapi: permanent or not, and whether the method may change.
            "permanent" | "temporary" | "rewritable" => {
                let on = args.first().and_then(Val::as_bool) != Some(false);
                let now = map.get("status").and_then(|s| s.as_int()).unwrap_or(302);
                let lasting = match name {
                    "permanent" => on,
                    "temporary" => !on,
                    _ => matches!(now, 301 | 308),
                };
                let kept = match name {
                    "rewritable" => !on,
                    _ => matches!(now, 307 | 308),
                };
                let status = match (lasting, kept) {
                    (true, false) => 301.0,
                    (true, true) => 308.0,
                    (false, false) => 302.0,
                    (false, true) => 307.0,
                };
                map.set("status", Val::Num(status));
            }
            _ => {}
        }
        reply.clone()
    }

    /// new Response(body, { status, headers })
    pub fn web_reply(&self, args: &[Val], mime: Option<&str>) -> Val {
        let init = args.get(1);
        let status = match init {
            Some(Val::Num(_) | Val::Int(_)) => init.cloned(),
            Some(init) => init.entry("status"),
            None => None,
        };
        let mut mime = mime.map(str::to_owned);
        if let Some(headers) = init.and_then(|i| i.entry("headers")) {
            for (key, val) in headers.entries() {
                if key.eq_ignore_ascii_case("content-type") {
                    mime = val.as_str().map(|m| full_mime(&m)).or(mime);
                }
            }
        }
        reply_map(
            args.first().cloned().filter(|b| !b.is_nothing()),
            status,
            mime,
        )
    }

    /// What a handler returned is its answer.
    pub fn reply_value(&self, val: &Val, default: i64) {
        self.deeper((), || self.reply_value_in(val, default))
    }

    fn reply_value_in(&self, val: &Val, default: i64) {
        match val {
            Val::OneOf(all) => {
                // Something not found is answered before, or not thought of.
                let some = all.iter().any(|v| !v.is_nothing());
                for one in all.iter().filter(|v| !some || !v.is_nothing()) {
                    self.reply_value(one, default);
                }
            }
            Val::Map(map) if map.get("%reply").is_some() => {
                let status = match map.get("status") {
                    None | Some(Val::Nothing) => Some(self.current_status().unwrap_or(default)),
                    Some(status) => status.as_int(),
                };
                let body = map.get("body");
                if map.get("%redirect").is_some() {
                    self.redirected(status);
                    return;
                }
                let (own, mut schema) = match &body {
                    Some(body) => self.sent(body),
                    None => (None, None),
                };
                if matches!(status, Some(204 | 304)) {
                    schema = None;
                }
                let mime = map
                    .get("mime")
                    .and_then(|m| m.as_str())
                    .map(|m| full_mime(&m))
                    .or(own)
                    .filter(|_| schema.is_some());
                self.note(|r| r.reply(status, mime, schema));
            }
            Val::Sym(sym) if matches!(sym.kind, SymKind::Http(Http::Response(_))) => {}
            other => {
                if self.error_status(other).is_some() {
                    self.thrown(other);
                    return;
                }
                let (status, open) = {
                    let records = self.records.borrow();
                    records
                        .last()
                        .map_or((None, false), |r| (r.status, r.status_open))
                };
                let status = if open {
                    None
                } else {
                    Some(status.unwrap_or(default))
                };
                let (mime, mut schema) = self.sent(other);
                let expected = self
                    .records
                    .borrow()
                    .last()
                    .and_then(|r| r.expected.clone());
                if schema.is_some() && status.is_none_or(|s| s < 300) {
                    schema = expected.or(schema);
                }
                let mime = self.current_mime().or(mime).filter(|_| schema.is_some());
                self.note(|r| r.reply(status, mime, schema));
            }
        }
    }

    // ----- Errors -----

    /// The status an error object is answered with.
    pub fn error_status(&self, val: &Val) -> Option<i64> {
        self.error_at(val, 0)
    }

    fn error_at(&self, val: &Val, depth: u32) -> Option<i64> {
        if depth > 5 {
            return None;
        }
        match val {
            Val::Map(map) if map.get("%error").is_some() => ["statusCode", "status"]
                .iter()
                .find_map(|key| map.get(key)?.as_int())
                .filter(|s| (300..600).contains(s)),
            Val::Inst(inst) => {
                for key in ["statusCode", "status", "httpStatus", "httpCode", "code"] {
                    if let Some(status) = val.entry(key).and_then(|v| v.as_int()) {
                        if (300..600).contains(&status) {
                            return Some(status);
                        }
                    }
                }
                for key in ["statusCode", "status"] {
                    if let Some(status) = inst.class.find_fixed(key).and_then(|v| v.as_int()) {
                        return Some(status);
                    }
                }
                self.error_at(&val.entry("%base")?, depth + 1)
            }
            Val::Sym(_) => {
                let (of, args, _) = val.as_call()?;
                let (pkg, name) = of.ext_name().or_else(|| {
                    // createError.NotFound() and Boom.notFound() keep their owner.
                    of.origin()
                })?;
                if !is_error_library(pkg, &name) {
                    return None;
                }
                let last = match of.as_member() {
                    Some((_, member)) => member.to_owned(),
                    None => name.rsplit('.').next().unwrap_or(&name).to_owned(),
                };
                if pkg == "next/navigation" {
                    match last.as_str() {
                        "redirect" => return Some(307),
                        "permanentRedirect" => return Some(308),
                        _ => {}
                    }
                }
                if let Some(status) = status_word(&last) {
                    return Some(status);
                }
                for arg in args {
                    if let Some(status) = arg.as_int().filter(|s| (300..600).contains(s)) {
                        return Some(status);
                    }
                    for key in ["statusCode", "status"] {
                        if let Some(status) = arg.entry(key).and_then(|v| v.as_int()) {
                            return Some(status);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// An error leaves the function that is running: a try around it gets it.
    pub fn raised(&self, err: &Val) {
        let caught = self
            .trying
            .borrow_mut()
            .last_mut()
            .map(|t| t.thrown.push(err.clone()));
        if caught.is_none() {
            self.thrown(err);
        }
    }

    /// Nothing is there: the application may have an answer of its own.
    pub fn missing(&self, status: i64) {
        let family = self.family_now();
        match self.own_answer("missing", &family, status, None) {
            Some(own) => self.own_replies(own, status),
            None => self.failed(status),
        }
    }

    fn own_replies(&self, own: Vec<Reply>, status: i64) {
        if own.is_empty() {
            self.note(|r| r.reply(Some(status), None, Some(unknown_schema())));
        }
        for reply in own {
            self.note(|r| r.reply(reply.status, reply.mime, reply.schema));
        }
    }

    pub fn failed(&self, status: i64) {
        self.failed_by(status, None);
    }

    /// The answer the application or the framework makes of an error.
    pub fn failed_by(&self, status: i64, err: Option<&Val>) {
        let family = self.family_now();
        let nest = err.and_then(|e| self.nest_error(e));
        let kind = if nest.is_some() {
            "nest"
        } else {
            family.as_str()
        };
        if let Some(own) = self.own_answer("errors", kind, status, err) {
            self.own_replies(own, status);
            return;
        }
        if let Some(schema) = nest {
            self.note(|r| r.reply(Some(status), Some(JSON.to_owned()), Some(schema)));
            return;
        }
        let text = json!({"type": "string"});
        let made = |fields: &[(&str, &str)]| {
            let mut props = serde_json::Map::new();
            for (name, kind) in fields {
                props.insert((*name).to_owned(), json!({"type": kind}));
            }
            let names: Vec<&str> = fields.iter().map(|(n, _)| *n).collect();
            json!({"type": "object", "properties": props, "required": names})
        };
        let (mime, schema) = match family.as_str() {
            // Written by finalhandler as a small page.
            "express" if self.framework_now().starts_with("express") => (Some("text/html"), text),
            "koa" | "hono" => (Some("text/plain"), text),
            "hapi" => (
                Some(JSON),
                made(&[
                    ("statusCode", "integer"),
                    ("error", "string"),
                    ("message", "string"),
                ]),
            ),
            "fastify" => (
                Some(JSON),
                made(&[
                    ("statusCode", "integer"),
                    ("error", "string"),
                    ("message", "string"),
                ]),
            ),
            "restify" => (
                Some(JSON),
                made(&[("code", "string"), ("message", "string")]),
            ),
            "nitro" => (Some(JSON), {
                // Nitro also says which address it was.
                let mut body = made(&[
                    ("statusCode", "integer"),
                    ("statusMessage", "string"),
                    ("message", "string"),
                ]);
                body["properties"]["url"] = string_schema();
                body["properties"]["error"] = json!({"type": "boolean"});
                body
            }),
            "svelte" => {
                // A page for browsers, by what the caller accepts.
                self.note(|r| r.reply(Some(status), Some("text/html".to_owned()), Some(text)));
                (Some(JSON), made(&[("message", "string")]))
            }
            _ => (None, unknown_schema()),
        };
        self.note(|r| r.reply(Some(status), mime.map(str::to_owned), Some(schema)));
    }

    /// An error ends the handler.
    pub fn thrown(&self, val: &Val) {
        self.deeper((), || self.thrown_in(val))
    }

    fn thrown_in(&self, val: &Val) {
        if self.gives_on() {
            return;
        }
        match val {
            Val::OneOf(all) => {
                for one in all.iter() {
                    self.thrown(one);
                }
            }
            Val::Map(map) if map.get("%reply").is_some() => self.reply_value(val, 200),
            _ => {
                let Some(status) = self.error_status(val) else {
                    self.unexpected(val);
                    return;
                };
                {
                    if status >= 400 {
                        self.failed_by(status, Some(val));
                        return;
                    }
                    self.note(|r| {
                        r.reply(Some(status), None, None);
                    });
                }
            }
        }
    }
}

/// What an uploaded file says about itself.
pub(super) fn file_word(name: &str) -> Option<Val> {
    Some(match name {
        "name" | "originalname" | "filename" | "originalFilename" | "mimetype" | "type"
        | "path" | "destination" | "filepath" | "encoding" | "fieldname" | "newFilename"
        | "key" | "location" | "clientName" | "extname" => Val::shaped(string_schema()),
        "size" | "bytes" | "length" | "lastModified" => Js::whole_number(),
        "buffer" | "stream" | "data" => Val::shaped(json!({"type": "string", "format": "binary"})),
        _ => return None,
    })
}

/// Whether a schema that is known already is closer than a declared bare type.
fn says_more(known: &Value, declared: &Value) -> bool {
    let bare = declared.as_object().is_some_and(|o| o.len() == 1);
    let (a, b) = (known.get("type"), declared.get("type"));
    if !bare || a.is_none() || b.is_none() {
        return false;
    }
    if a == b {
        return known.as_object().is_some_and(|o| o.len() > 1);
    }
    a == Some(&json!("integer")) && b == Some(&json!("number"))
}

/// An answer that sends the client somewhere else.
pub(super) fn redirect_map(status: Val) -> Val {
    let made = reply_map(None, Some(status), None);
    if let Val::Map(map) = &made {
        map.set("%redirect", Val::Bool(true));
    }
    made
}

/// A reply that is still a value.
pub(super) fn reply_map(body: Option<Val>, status: Option<Val>, mime: Option<String>) -> Val {
    let mut items = vec![("%reply".to_owned(), Val::Bool(true))];
    if let Some(body) = body {
        items.push(("body".to_owned(), body));
    }
    if let Some(status) = status {
        items.push(("status".to_owned(), status));
    }
    if let Some(mime) = mime {
        items.push(("mime".to_owned(), Val::str(mime)));
    }
    Val::map(items)
}

/// Whether a value of this name is about who the caller is.
pub(super) fn is_user_word(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "user"
            | "auth"
            | "account"
            | "currentuser"
            | "session"
            | "jwt"
            | "jwtpayload"
            | "token"
            | "claims"
            | "principal"
            | "userid"
            | "authuser"
            | "authinfo"
            | "viewer"
            | "identity"
            | "credentials"
            | "decoded"
            | "admin"
    )
}

fn has_file(schema: &Value) -> bool {
    schema
        .get("properties")
        .and_then(Value::as_object)
        .is_some_and(|p| {
            p.values().any(|s| {
                s.get("format") == Some(&json!("binary"))
                    || s.get("items").and_then(|i| i.get("format")) == Some(&json!("binary"))
            })
        })
}

/// The media type a file is sent with, by the ending of its name.
pub(super) fn mime_of(path: &str) -> Option<&'static str> {
    let name = path.rsplit(['/', '\\']).next()?;
    let (_, ext) = name.rsplit_once('.')?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "txt" | "log" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => JSON,
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        _ => return None,
    })
}

/// Express takes short names such as json and html.
pub(super) fn full_mime(text: &str) -> String {
    let plain = text.split(';').next().unwrap_or(text).trim();
    match plain.trim_start_matches('.') {
        "json" => JSON.to_owned(),
        "html" => "text/html".to_owned(),
        "text" | "txt" => "text/plain".to_owned(),
        "xml" => "application/xml".to_owned(),
        "csv" => "text/csv".to_owned(),
        "pdf" => "application/pdf".to_owned(),
        "png" => "image/png".to_owned(),
        _ => plain.to_owned(),
    }
}

pub(super) fn is_error_library(pkg: &str, name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    match pkg {
        "@nestjs/common" => last.ends_with("Exception"),
        "http-errors"
        | "@hapi/boom"
        | "boom"
        | "restify-errors"
        | "@tsed/exceptions"
        | "@feathersjs/errors"
        | "http-errors-enhanced"
        | "hono/http-exception" => true,
        "h3" | "nitropack" | "nuxt" | "#imports" => matches!(last, "createError" | "HTTPError"),
        "@sveltejs/kit" => matches!(last, "error" | "redirect"),
        "next/navigation" => {
            matches!(
                last,
                "notFound" | "redirect" | "permanentRedirect" | "forbidden" | "unauthorized"
            )
        }
        "elysia" => last.ends_with("Error"),
        "routing-controllers" | "@loopback/rest" => {
            last.ends_with("Error") || name.contains("HttpErrors")
        }
        "@fastify/sensible" => true,
        "@adonisjs/core" | "@adonisjs/core/exceptions" => {
            last.contains("rror") || last.contains("Exception")
        }
        _ => false,
    }
}

/// The status a word such as NotFoundException stands for.
pub(super) fn status_word(word: &str) -> Option<i64> {
    let low: String = word
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    let mut core = low.as_str();
    for end in ["exception", "error"] {
        if let Some(short) = core.strip_suffix(end) {
            // InternalServerError keeps its last word.
            if short != "internalserver" && !short.is_empty() {
                core = short;
            }
        }
    }
    Some(match core {
        "ok" => 200,
        "created" => 201,
        "accepted" => 202,
        "nonauthoritativeinformation" => 203,
        "nocontent" => 204,
        "resetcontent" => 205,
        "partialcontent" => 206,
        "movedpermanently" | "permanentredirect" => 301,
        "found" => 302,
        "seeother" => 303,
        "notmodified" => 304,
        "temporaryredirect" => 307,
        "badrequest" => 400,
        "unauthorized" | "unauthorised" | "notauthenticated" | "invalidcredentials" => 401,
        "paymentrequired" => 402,
        "forbidden" | "notauthorized" => 403,
        "notfound" | "resourcenotfound" => 404,
        "methodnotallowed" => 405,
        "notacceptable" => 406,
        "proxyauthrequired" | "proxyauthenticationrequired" => 407,
        "requesttimeout" | "clienttimeout" => 408,
        "conflict" => 409,
        "gone" | "resourcegone" => 410,
        "lengthrequired" => 411,
        "preconditionfailed" => 412,
        "payloadtoolarge" | "requestentitytoolarge" | "entitytoolarge" | "contenttoolarge" => 413,
        "uritoolong" => 414,
        "unsupportedmediatype" => 415,
        "rangenotsatisfiable" => 416,
        "expectationfailed" => 417,
        "imateapot" | "teapot" => 418,
        "misdirected" => 421,
        "unprocessableentity" | "unprocessable" | "baddata" | "unprocessablecontent" => 422,
        "locked" => 423,
        "faileddependency" => 424,
        "toomanyrequests" => 429,
        "internalservererror"
        | "internal"
        | "internalerror"
        | "badimplementation"
        | "internalserver" => 500,
        "notimplemented" => 501,
        "badgateway" => 502,
        "serviceunavailable" | "serverunavailable" | "unavailable" => 503,
        "gatewaytimeout" => 504,
        "httpversionnotsupported" => 505,
        _ => return None,
    })
}
