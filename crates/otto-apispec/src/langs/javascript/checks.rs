//! Functions of libraries that read, check or answer a request.

use serde_json::{json, Value};

use super::handler::{redirect_map, reply_map};
use super::interp::Js;
use super::routers::part_named;
use super::schema::{family_of, Family};
use crate::ast::Nd;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Http, Slot, SymKind, Val};
use crate::model::{unknown_schema, Scheme};

const PARSE: &[&str] = &[
    "parse",
    "parseAsync",
    "safeParse",
    "safeParseAsync",
    "spa",
    "validate",
    "validateAsync",
    "validateSync",
    "tryValidate",
    "cast",
    "Check",
    "Parse",
    "Decode",
    "assert",
    "allows",
    "decode",
    "from",
    "()",
];

impl Js {
    /// schema.parse(value) in the forms the libraries have.
    pub fn schema_method(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        if !PARSE.contains(&name) {
            return None;
        }
        let (origin, _) = of.origin()?;
        let family = family_of(origin);
        let schema = match (family, origin) {
            (Some(_), _) => {
                // vine.validate({ schema, data })
                if let (Some(schema), "validate") =
                    (args.first().and_then(|a| a.entry("schema")), name)
                {
                    let (schema, _) = self.built_schema(&schema)?;
                    let data = args[0].entry("data").unwrap_or(Val::Nothing);
                    return Some(self.checked(&data, schema));
                }
                self.built_schema(of)?.0
            }
            (None, "ajv" | "@sinclair/typebox/compiler" | "typebox/compile") => {
                let (_, args, _) = of.as_call()?;
                self.json_schema(args.first()?, 1)
            }
            _ => return None,
        };
        let value = args.first().cloned().unwrap_or(Val::Nothing);
        let typed = self.checked(&value, schema);
        Some(match (name, family) {
            ("safeParse" | "safeParseAsync" | "spa", _) => Val::map(vec![
                ("success".to_owned(), Js::boolean()),
                ("data".to_owned(), typed.clone()),
                ("output".to_owned(), typed),
                ("error".to_owned(), Val::opaque(None)),
                ("issues".to_owned(), Val::opaque(None)),
            ]),
            ("validate", Some(Family::Joi)) => Val::map(vec![
                ("value".to_owned(), typed),
                ("error".to_owned(), Val::opaque(None)),
                ("warning".to_owned(), Val::opaque(None)),
            ]),
            ("tryValidate", _) => Val::list(vec![Val::opaque(None), typed]),
            ("Check" | "allows", _) | ("()", None) => Js::boolean(),
            _ => typed,
        })
    }

    /// A value was checked against a schema: note it and give the result.
    pub fn checked(&self, value: &Val, schema: Value) -> Val {
        if let Some(part) = value.as_http() {
            if let Http::Request(_) | Http::Context(_) = part {
                // schema.parse(req) covers body, query and params by name.
                self.check_named(&schema, None);
            } else {
                self.check_part(part, schema.clone(), true);
            }
        } else if let Val::Map(map) = value {
            let items = map.items.borrow().clone();
            if items.iter().any(|(_, v)| v.as_http().is_some()) {
                self.check_named(&schema, Some(&items));
            }
        } else if value.ext_name() == Some(("%global", "process.env".to_owned())) {
            return self.environment(&schema);
        }
        Val::shaped(schema)
    }

    /// Check each part of the request with the property of the same name.
    fn check_named(&self, schema: &Value, items: Option<&[(String, Val)]>) {
        let whole = self.settled(schema);
        let Some(props) = whole.get("properties").and_then(Value::as_object) else {
            return;
        };
        for (name, inner) in props {
            let part = match items {
                Some(items) => items
                    .iter()
                    .find(|(k, _)| k == name)
                    .and_then(|(_, v)| v.as_http().cloned()),
                None => part_named(name),
            };
            if let Some(part) = part {
                self.check_part(&part, inner.clone(), true);
            }
        }
    }

    /// Settings read from the environment through a schema with defaults.
    fn environment(&self, schema: &Value) -> Val {
        let mut props = serde_json::Map::new();
        let whole = self.env_names(schema, &mut props, 0);
        let mut items = Vec::new();
        for (name, inner) in props {
            // z.string().default('false').transform((v) => v === 'true') is a switch;
            // the text alone would count as true. A switch can be set either way.
            let switch = inner.get("default").is_some_and(|default| match default {
                Value::Bool(_) => true,
                Value::String(text) => matches!(
                    text.to_ascii_lowercase().as_str(),
                    "true" | "false" | "yes" | "no" | "on" | "off" | "0" | "1"
                ),
                _ => false,
            });
            let val = match inner.get("default").filter(|_| !switch) {
                Some(default) => {
                    let val = super::interp::from_json(default);
                    if let Some(text) = val.as_str().filter(|t| t.contains('/')) {
                        self.defaults.borrow_mut().push((text, name.clone()));
                    }
                    val
                }
                None => Val::Sym(std::rc::Rc::new(crate::langs::script::value::Sym {
                    kind: SymKind::Env(name.clone()),
                    at: None,
                    ty: None,
                })),
            };
            items.push((name, val));
        }
        let all = Val::map(items);
        if let (false, Val::Map(map)) = (whole, &all) {
            map.open.set(true);
        }
        all
    }

    /// The settings a schema names, also one put together with .and() or a union.
    /// False when it may name others too.
    fn env_names(
        &self,
        schema: &Value,
        props: &mut serde_json::Map<String, Value>,
        depth: usize,
    ) -> bool {
        let schema = self.settled(schema);
        if let Some(own) = schema.get("properties").and_then(Value::as_object) {
            for (name, inner) in own {
                props.entry(name.clone()).or_insert_with(|| inner.clone());
            }
            return true;
        }
        let mut whole = false;
        for key in ["allOf", "anyOf", "oneOf"] {
            for part in schema
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                if depth > 8 {
                    return false;
                }
                let mut inner = serde_json::Map::new();
                let known = self.env_names(part, &mut inner, depth + 1);
                whole = known && key == "allOf" && (whole || props.is_empty());
                for (name, mut one) in inner {
                    // Only one of the forms has the default.
                    if key != "allOf" {
                        one = unknown_schema();
                    }
                    props.entry(name).or_insert(one);
                }
            }
        }
        whole
    }

    /// Checks written as functions of a library: v.parse(schema, value).
    pub fn schema_check(&self, pkg: &str, name: &str, args: &[Val]) -> Option<Val> {
        let last = name.rsplit('.').next().unwrap_or(name);
        let by_schema = |schema: &Val, value: &Val| -> Option<Val> {
            let (schema, _) = self.built_schema(schema)?;
            Some(self.checked(value, schema))
        };
        let first = args.first()?;
        let done = match (pkg, last) {
            ("valibot", "parse" | "parseAsync" | "safeParse" | "safeParseAsync") => {
                by_schema(first, args.get(1)?)?
            }
            (p, "parse" | "parseSafe") if p.contains("data-schema") => {
                by_schema(first, args.get(1)?)?
            }
            ("superstruct", "assert" | "create" | "validate" | "is") => {
                by_schema(args.get(1)?, first)?
            }
            ("joi" | "@hapi/joi", "attempt" | "assert") => by_schema(args.get(1)?, first)?,
            ("@sinclair/typebox/value" | "typebox/value" | "typebox/schema", _) => {
                by_schema(first, args.last()?)?
            }
            ("class-transformer", "plainToInstance" | "plainToClass") => {
                let Val::Class(class) = first else {
                    return None;
                };
                let schema = self.class_schema(class);
                self.checked(args.get(1)?, schema)
            }
            ("class-transformer", "instanceToPlain" | "classToPlain") => first.clone(),
            _ => return None,
        };
        Some(match last {
            "safeParse" | "safeParseAsync" => Val::map(vec![
                ("success".to_owned(), Js::boolean()),
                ("output".to_owned(), done),
                ("issues".to_owned(), Val::opaque(None)),
            ]),
            "parseSafe" => Val::map(vec![
                ("success".to_owned(), Js::boolean()),
                ("value".to_owned(), done),
                ("issues".to_owned(), Val::opaque(None)),
            ]),
            "Check" | "is" => Js::boolean(),
            _ => done,
        })
    }

    /// Functions that take the request, or make an answer.
    pub fn request_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        let last = name.rsplit('.').next().unwrap_or(name);
        match pkg {
            "%remix" => {
                self.remix_config_call(last, args, at);
                Some(Val::Nothing)
            }
            "@nuxt/kit" | "nuxt/kit"
                if last == "addServerHandler" || last == "addDevServerHandler" =>
            {
                if last == "addServerHandler" {
                    self.handler_added(args.first()?);
                }
                Some(Val::Nothing)
            }
            "cookie" | "cookies" | "@std/http/cookie" | "@std/http"
                if self.following() && matches!(last, "parse" | "parseCookie" | "getCookies") =>
            {
                let of_request = match args.first()?.as_http() {
                    Some(Http::Field(Slot::Header, key)) => key.eq_ignore_ascii_case("cookie"),
                    Some(Http::Headers) => true,
                    _ => false,
                };
                of_request.then(|| Val::http(Http::Cookies))
            }
            "h3" | "nitropack" | "nitropack/runtime" | "nitro" | "nitro/h3" | "nuxt"
            | "#imports" | "h3-nightly" => self.h3_function(last, args, at),
            "@sveltejs/kit" => match last {
                "json" => Some(self.web_reply(args, Some("application/json"))),
                "text" => Some(self.web_reply(args, Some("text/plain"))),
                "fail" => Some(reply_map(args.get(1).cloned(), args.first().cloned(), None)),
                "error" | "redirect" => {
                    if last == "redirect" {
                        self.sent_to(args.get(1));
                    }
                    let made = Val::call(Val::ext(pkg, &[last]), args.to_vec(), Vec::new(), at);
                    // Version 2 throws by itself.
                    if self.following() {
                        self.thrown(&made);
                    }
                    Some(made)
                }
                _ => None,
            },
            "@remix-run/node"
            | "@remix-run/server-runtime"
            | "@remix-run/cloudflare"
            | "@remix-run/deno"
            | "@remix-run/react"
            | "react-router"
            | "react-router-dom" => match last {
                "json" | "data" | "defer" => Some(self.web_reply(args, Some("application/json"))),
                "redirect" | "redirectDocument" => {
                    self.sent_to(args.first());
                    let status = args.get(1).map(|s| s.entry("status").unwrap_or(s.clone()));
                    Some(reply_map(
                        None,
                        Some(status.unwrap_or(Val::Num(302.0))),
                        None,
                    ))
                }
                _ => None,
            },
            "elysia" if self.following() && matches!(last, "redirect" | "status" | "error") => {
                let context = Http::Context("elysia");
                Some(self.http_call(&context, last, args.to_vec(), at))
            }
            p if p.starts_with("remix/response") || p.starts_with("@remix-run/response") => {
                let redirect = last.to_ascii_lowercase().contains("redirect");
                match last {
                    _ if redirect => {
                        self.sent_to(args.first());
                        let status = args.get(1).map(|s| s.entry("status").unwrap_or(s.clone()));
                        let status = status.filter(|s| !s.is_nothing());
                        Some(reply_map(
                            None,
                            Some(status.unwrap_or(Val::Num(302.0))),
                            None,
                        ))
                    }
                    "createHtmlResponse" | "html" => Some(self.web_reply(args, Some("text/html"))),
                    "createFileResponse" | "file" => Some(reply_map(
                        Some(Val::shaped(json!({"type": "string", "format": "binary"}))),
                        None,
                        Some("application/octet-stream".to_owned()),
                    )),
                    "compressResponse" => args.first().cloned(),
                    _ => None,
                }
            }
            "next/server" | "next/server.js" => match name {
                "NextResponse.json" => Some(self.web_reply(args, Some("application/json"))),
                "NextResponse.redirect" => {
                    self.sent_to(args.first());
                    let status = args.get(1).map(|s| s.entry("status").unwrap_or(s.clone()));
                    Some(reply_map(
                        None,
                        Some(status.unwrap_or(Val::Num(307.0))),
                        None,
                    ))
                }
                "NextResponse" => Some(self.web_reply(args, None)),
                "NextResponse.next" | "NextResponse.rewrite" => Some(Val::Nothing),
                _ => None,
            },
            "next/headers" if self.following() => match last {
                "headers" => Some(Val::http(Http::Headers)),
                "cookies" => Some(Val::http(Http::Cookies)),
                _ => None,
            },
            "next/navigation" if self.following() => {
                let made = Val::call(Val::ext(pkg, &[last]), args.to_vec(), Vec::new(), at);
                self.thrown(&made);
                Some(made)
            }
            "hono/cookie" => match last {
                "getCookie" | "getSignedCookie" => {
                    let key = args.iter().rev().find_map(Val::as_str);
                    Some(match key {
                        Some(key) => self.field(Slot::Cookie, &key),
                        None => Val::http(Http::Cookies),
                    })
                }
                _ => Some(Val::Nothing),
            },
            "hono/streaming" if self.following() => {
                let mime = match last {
                    "streamSSE" => "text/event-stream",
                    "streamText" => "text/plain",
                    _ => self.bare_mime(at),
                };
                let set = self.current_mime().filter(|_| last == "stream");
                let mime = set.as_deref().unwrap_or(mime);
                Some(reply_map(
                    Some(Val::shaped(string_schema())),
                    None,
                    Some(mime.to_owned()),
                ))
            }
            "jsonwebtoken"
            | "jose"
            | "hono/jwt"
            | "hono/utils/jwt"
            | "fast-jwt"
            | "jwt-simple"
            | "@node-rs/jsonwebtoken"
            | "aws-jwt-verify"
                if self.following()
                    && matches!(
                        last,
                        "verify" | "jwtVerify" | "decode" | "verifyAsync" | "jwtDecrypt"
                    ) =>
            {
                self.token_checked(last != "decode");
                // The callback form gives the claims to a function.
                let callbacks: Vec<Val> =
                    args.iter().filter(|a| a.is_callable()).cloned().collect();
                self.outside(&callbacks);
                Some(Val::http(Http::User))
            }
            "basic-auth" if self.following() => {
                self.note(|r| r.scheme(Scheme::Basic));
                Some(Val::opaque(at))
            }
            "next-auth"
            | "next-auth/next"
            | "next-auth/jwt"
            | "@auth/sveltekit"
            | "@auth/express"
            | "@clerk/nextjs"
            | "@clerk/nextjs/server"
            | "@clerk/express"
            | "@auth0/nextjs-auth0"
            | "iron-session"
                if self.following() =>
            {
                self.note(|r| r.session = true);
                let version_five = at.is_some_and(|n| {
                    self.project
                        .version_of(&n.f.rel, "next-auth")
                        .is_some_and(|v| v.contains('5') || v == "beta")
                });
                if pkg.starts_with("next-auth") {
                    let name = if version_five {
                        "authjs.session-token"
                    } else {
                        "next-auth.session-token"
                    };
                    self.note(|r| r.scheme(Scheme::Cookie(name.to_owned())));
                }
                Some(Val::http(Http::User))
            }
            "url" if matches!(last, "parse" | "URL") => match args.first()?.as_http() {
                Some(Http::Url | Http::Request(_) | Http::Path) => Some(Val::http(Http::Url)),
                _ => None,
            },
            "querystring" | "qs" if last == "parse" => match args.first()?.as_http() {
                Some(Http::Url | Http::Query) => Some(Val::http(Http::Query)),
                Some(Http::Body) => Some(Val::http(Http::Form)),
                _ => None,
            },
            "node:stream/consumers" | "stream/consumers" if self.following() => match last {
                "json" => {
                    self.note(|r| r.body_whole = true);
                    Some(Val::http(Http::Body))
                }
                "text" => {
                    self.note(|r| r.body("text/plain", string_schema()));
                    Some(Val::body_text())
                }
                _ => {
                    self.note(|r| {
                        r.body_raw = true;
                        r.body_whole = true;
                    });
                    Some(Val::opaque(at))
                }
            },
            "co-body" | "micro" | "raw-body" if self.following() => match last {
                "json" => {
                    self.note(|r| r.body_whole = true);
                    Some(Val::http(Http::Body))
                }
                "form" => Some(Val::http(Http::Form)),
                "send" => {
                    let reply = reply_map(args.get(2).cloned(), args.get(1).cloned(), None);
                    self.reply_value(&reply, 200);
                    Some(Val::http(Http::Response("express")))
                }
                _ => None,
            },
            "passport" | "koa-passport" | "@fastify/passport" if last == "use" => {
                let strategy = args.last()?;
                let name = match args.first().and_then(Val::as_str) {
                    Some(name) => name,
                    None => strategy_name(strategy)?,
                };
                self.shared
                    .borrow_mut()
                    .insert(format!("passport:{name}"), strategy.clone());
                Some(Val::Nothing)
            }
            _ => None,
        }
    }

    /// A signed token was checked. Without a condition around it a caller
    /// without one does not get further.
    fn token_checked(&self, strict: bool) {
        let sure = self.unsure.get() == 0;
        self.note(|r| {
            let header = r
                .reads
                .iter()
                .any(|x| x.slot == Slot::Header && x.name.eq_ignore_ascii_case("authorization"));
            if header {
                r.scheme(Scheme::Bearer);
            }
            if strict && sure {
                r.denies = true;
            }
        });
    }

    /// Run the validator of readValidatedBody and the like.
    fn validated(&self, part: Http, check: Option<&Val>) -> Val {
        let value = Val::http(part.clone());
        let Some(check) = check else { return value };
        if let Some((schema, _)) = self.built_schema(check) {
            return self.checked(&value, schema);
        }
        match check {
            Val::Func(_) => {
                let done = self.call_val(check, vec![value], None);
                match done.entry("data") {
                    Some(data) => data,
                    None => done,
                }
            }
            Val::Sym(_) => self.call_val(check, vec![value], None),
            _ => value,
        }
    }

    /// createCookie('theme').parse(header) and the sessions made of a cookie,
    /// as Remix and React Router have them.
    pub fn cookie_call(&self, of: &Val, name: &str) -> Option<Val> {
        if !self.following() || !matches!(name, "parse" | "getSession") {
            return None;
        }
        let (made, args, _) = of.as_call()?;
        let (_, maker) = made.ext_name()?;
        let maker = maker.rsplit('.').next().unwrap_or(&maker).to_owned();
        let named = |val: &Val| -> Option<String> {
            // A cookie made before, or the settings of one.
            match val.as_call() {
                Some((_, args, _)) => args.first()?.as_str(),
                None => val.entry("name")?.as_str(),
            }
        };
        if name == "parse" && maker == "createCookie" {
            return Some(self.field(Slot::Cookie, &args.first()?.as_str()?));
        }
        if name == "getSession" && maker.ends_with("SessionStorage") {
            let cookie = args.first().and_then(|o| o.entry("cookie"));
            let cookie = cookie
                .and_then(|c| named(&c))
                .unwrap_or_else(|| "__session".to_owned());
            self.note(|r| {
                r.session = true;
                r.read(Slot::Cookie, &cookie, string_schema(), false);
                r.guards.push(Scheme::Cookie(cookie.clone()));
            });
            return Some(Val::http(Http::Session));
        }
        None
    }

    /// What validators of Hono answer when a part of the request does not fit.
    pub fn refused_by(&self, pkg: &str, own: Option<&Val>, part: &Http) {
        let text = json!({"type": "string"});
        let open = json!({"type": "object", "additionalProperties": true});
        if pkg == "hono/handler" {
            let issue = json!({"type": "object", "properties": {"message": text, "path": text}, "required": ["message"]});
            let slot = json!({
                "type": "object",
                "properties": {"slot": text, "issues": {"type": "array", "items": issue}},
                "required": ["slot", "issues"],
            });
            let whole = json!({
                "type": "object",
                "properties": {"error": text, "issues": {"type": "array", "items": slot}},
                "required": ["error", "issues"],
            });
            self.note(|r| r.reply(Some(400), Some("application/json".to_owned()), Some(whole)));
            return;
        }
        if let Some(hook) = own {
            let result = Val::map(vec![
                ("success".to_owned(), Val::Bool(false)),
                ("error".to_owned(), Val::shaped(open.clone())),
                ("data".to_owned(), Val::http(part.clone())),
            ]);
            let done = self.call_val(hook, vec![result, Val::http(Http::Context("hono"))], None);
            let all = match done {
                Val::OneOf(all) => all.to_vec(),
                other => vec![other],
            };
            let mut sent = false;
            for one in all.iter().filter(|v| v.entry("%reply").is_some()) {
                self.reply_value(one, 200);
                sent = true;
            }
            if sent
                || self
                    .records
                    .borrow()
                    .last()
                    .is_some_and(|r| !r.replies.is_empty())
            {
                return;
            }
        }
        let whole = if pkg == "@hono/zod-validator" {
            json!({
                "type": "object",
                "properties": {"success": {"type": "boolean"}, "error": open},
                "required": ["success", "error"],
            })
        } else {
            unknown_schema()
        };
        let mime = (pkg == "@hono/zod-validator").then(|| "application/json".to_owned());
        self.note(|r| r.reply(Some(400), mime, Some(whole)));
    }

    fn h3_function(&self, name: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let key = args.get(1).and_then(Val::as_str);
        if matches!(name, "toNodeListener" | "toWebHandler" | "createRouter") {
            return None;
        }
        if !self.following() {
            return None;
        }
        Some(match name {
            "readBody" => {
                self.also_forms(&["application/x-www-form-urlencoded"]);
                self.note(|r| r.body_whole = true);
                Val::http(Http::Body)
            }
            "readRawBody" => {
                self.note(|r| r.body_whole = true);
                Val::opaque(at)
            }
            "readValidatedBody" => {
                self.also_forms(&["application/x-www-form-urlencoded"]);
                self.validated(Http::Body, args.get(1))
            }
            "getValidatedQuery" => self.validated(Http::Query, args.get(1)),
            "getValidatedRouterParams" => self.validated(Http::Params, args.get(1)),
            "readFormData" => {
                self.note(|r| r.form_whole = true);
                Val::http(Http::Form)
            }
            "readMultipartFormData" => {
                self.note(|r| r.body("multipart/form-data", unknown_schema()));
                Val::opaque(at)
            }
            "getQuery" => Val::http(Http::Query),
            "getRouterParam" => self.field(Slot::Path, &key?),
            "getRouterParams" => Val::http(Http::Params),
            "getHeader" | "getRequestHeader" => self.field(Slot::Header, &key?),
            "getHeaders" | "getRequestHeaders" => Val::http(Http::Headers),
            "getCookie" => self.field(Slot::Cookie, &key?),
            "parseCookies" => Val::http(Http::Cookies),
            "getRequestURL" | "getRequestPath" => Val::http(Http::Url),
            "getMethod" => Val::http(Http::Method),
            "assertMethod" | "isMethod" => {
                let names: Vec<String> = args
                    .get(1)?
                    .items()
                    .iter()
                    .filter_map(Val::as_str)
                    .collect();
                let now = self.method_now();
                let fits = now.map(|m| names.iter().any(|n| n.eq_ignore_ascii_case(&m)));
                self.note(|r| r.methods.extend(names));
                match fits {
                    Some(fits) => {
                        if !fits && name == "assertMethod" {
                            self.failed(405);
                        }
                        Val::Bool(fits)
                    }
                    None => Js::boolean(),
                }
            }
            "setResponseStatus" => {
                let status = args.get(1).cloned().unwrap_or(Val::Nothing);
                self.http_set(&Http::Response("nitro"), "status", status, at);
                Val::Nothing
            }
            "setHeader" | "setResponseHeader" | "appendHeader" | "appendResponseHeader" => {
                self.http_call(
                    &Http::Response("nitro"),
                    "setHeader",
                    args.get(1..).unwrap_or_default().to_vec(),
                    at,
                );
                Val::Nothing
            }
            "sendRedirect" => {
                self.sent_to(args.get(1));
                redirect_map(args.get(2).cloned().unwrap_or(Val::Num(302.0)))
            }
            "redirect" => {
                self.sent_to(args.first());
                redirect_map(args.get(1).cloned().unwrap_or(Val::Num(302.0)))
            }
            "sendNoContent" | "noContent" => {
                let status = args.iter().find(|a| a.as_int().is_some()).cloned();
                reply_map(None, Some(status.unwrap_or(Val::Num(204.0))), None)
            }
            "send" => reply_map(
                args.get(1).cloned(),
                None,
                args.get(2).and_then(Val::as_str).or(self.current_mime()),
            ),
            "sendStream" | "serveStatic" => {
                let mime = self.current_mime().filter(|_| name == "sendStream");
                let mime = mime.unwrap_or_else(|| "application/octet-stream".to_owned());
                let schema = if mime.starts_with("text/") {
                    string_schema()
                } else {
                    json!({"type": "string", "format": "binary"})
                };
                reply_map(Some(Val::shaped(schema)), None, Some(mime))
            }
            "createEventStream" => reply_map(
                Some(Val::shaped(string_schema())),
                None,
                Some("text/event-stream".to_owned()),
            ),
            "requireUserSession" | "requireSession" | "requireAuthSession" => {
                self.note(|r| {
                    r.session = true;
                    r.denies = true;
                    r.reply(Some(401), None, Some(unknown_schema()));
                    if name == "requireUserSession" {
                        r.scheme(Scheme::Cookie("nuxt-session".to_owned()));
                    }
                });
                Val::http(Http::User)
            }
            "getUserSession" | "getSession" | "useSession" | "getServerSession" => {
                self.note(|r| r.session = true);
                Val::http(Http::Session)
            }
            "setHeaders" | "setResponseHeaders" => {
                for (key, val) in args.get(1).map(Val::entries).unwrap_or_default() {
                    let args = vec![Val::str(key), val];
                    self.http_call(&Http::Response("nitro"), "setHeader", args, at);
                }
                Val::Nothing
            }
            "setCookie"
            | "deleteCookie"
            | "removeResponseHeader"
            | "handleCors"
            | "handleCacheHeaders" => Val::Nothing,
            // createError stays a call, so that throwing it tells the status.
            _ => return None,
        })
    }
}

/// The name a passport strategy has when none is given.
pub(super) fn strategy_name(strategy: &Val) -> Option<String> {
    let (pkg, name) = strategy.origin()?;
    Some(
        match pkg {
            "passport-jwt" => "jwt",
            "passport-local" => "local",
            "passport-http" if name.contains("Digest") => "digest",
            "passport-http" => "basic",
            "passport-http-bearer" => "bearer",
            "passport-headerapikey" => "headerapikey",
            "passport-anonymous" => "anonymous",
            "passport-cookie" => "cookie",
            "passport-custom" => "custom",
            "passport-unique-token" => "token",
            other => {
                return Some(
                    other
                        .rsplit('/')
                        .next()
                        .unwrap_or(other)
                        .trim_start_matches("passport-")
                        .split('-')
                        .next()
                        .unwrap_or(other)
                        .to_owned(),
                )
            }
        }
        .to_owned(),
    )
}
