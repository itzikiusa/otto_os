//! What the middleware on the way to a handler asks for.

use std::rc::Rc;

use serde_json::{json, Value};

use super::checks::strategy_name;
use super::interp::Js;
use super::routers::{flat, part_named};
use crate::langs::script::record::{both, string_schema, Record};
use crate::langs::script::value::{Class, Func, Http, Slot, Val};
use crate::model::{unknown_schema, Auth, Scheme};

/// What is known on the way from the application to the handler.
#[derive(Default)]
pub(super) struct Way {
    pub auth: Option<Auth>,
    /// Logins that were looked at without turning anyone away.
    pub offered: Vec<Scheme>,
    /// The cookie of the session library, when there is one.
    pub session: Option<String>,
    /// Everything the middleware reads and answers.
    pub record: Record,
    /// Something turns callers away and sounds like a login; it only counts when
    /// nothing else on the way says what is asked for.
    pub guessed: bool,
    /// The code followed now is the handler itself.
    pub at_handler: bool,
}

impl Way {
    pub fn add(&mut self, auth: Auth) {
        self.auth = Some(match self.auth.take() {
            Some(known) => both(known, auth),
            None => auth,
        });
    }

    pub fn offer(&mut self, schemes: &[Scheme]) {
        for scheme in schemes {
            if !self.offered.contains(scheme) {
                self.offered.push(scheme.clone());
            }
        }
    }

    /// The login of the whole way.
    pub fn finish(&self) -> Auth {
        match &self.auth {
            Some(Auth::None) | None if !self.offered.is_empty() => any(&self.offered, true),
            Some(auth) => auth.clone(),
            None if self.guessed => Auth::Unknown,
            None => Auth::None,
        }
    }

    /// Take over what one piece of code showed.
    pub fn follow(&mut self, js: &Js, mut record: Record, name: &str, reads: bool) {
        let mut schemes = credentials(js, &record);
        if self.at_handler {
            // A token in the query of a handler is what it works on.
            schemes.retain(|s| !matches!(s, Scheme::Query(_)));
        }
        if std::mem::take(&mut record.login_unknown) {
            self.add(Auth::Unknown);
        } else if record.denies {
            if !schemes.is_empty() {
                self.add(any(&schemes, false));
            } else if record.session {
                if !self.offered.is_empty() {
                    let offered = std::mem::take(&mut self.offered);
                    self.add(any(&offered, false));
                } else if matches!(self.auth, None | Some(Auth::None)) {
                    match &self.session {
                        Some(cookie) => self.add(Auth::Schemes {
                            any_of: vec![vec![Scheme::Cookie(cookie.clone())]],
                            optional: false,
                        }),
                        None => self.add(Auth::Unknown),
                    }
                }
            } else if sounds_like_login(name) && self.auth.is_none() {
                self.guessed = true;
            }
        } else if record.user_set && !schemes.is_empty() {
            self.offer(&schemes);
        } else if record.lost && sounds_like_login(name) {
            self.add(Auth::Unknown);
        }
        // The credentials are the login, not parameters.
        record.reads.retain(|r| {
            let own = schemes.iter().any(|s| match s {
                Scheme::Bearer | Scheme::Basic => {
                    r.slot == Slot::Header && r.name.eq_ignore_ascii_case("authorization")
                }
                Scheme::Header(n) => r.slot == Slot::Header && r.name.eq_ignore_ascii_case(n),
                Scheme::Cookie(n) => r.slot == Slot::Cookie && r.name == *n,
                Scheme::Query(n) => r.slot == Slot::Query && r.name == *n,
            });
            !own
        });
        if !reads {
            // What logging and tracing look at is not part of the operation.
            record
                .reads
                .retain(|r| !matches!(r.slot, Slot::Header | Slot::Cookie));
            record.body_whole = false;
            record.form_whole = false;
        }
        record.lost &= self.at_handler;
        self.record.absorb(record);
    }
}

pub(super) fn any(schemes: &[Scheme], optional: bool) -> Auth {
    Auth::Schemes {
        any_of: schemes.iter().map(|s| vec![s.clone()]).collect(),
        optional,
    }
}

/// The logins a piece of code looks at.
fn credentials(js: &Js, record: &Record) -> Vec<Scheme> {
    let mut out = record.schemes.clone();
    if !record.denies && !record.user_set {
        return out;
    }
    let mut others = Vec::new();
    for read in &record.reads {
        match read.slot {
            Slot::Header if read.name.eq_ignore_ascii_case("authorization") => {
                if !out
                    .iter()
                    .any(|s| matches!(s, Scheme::Bearer | Scheme::Basic))
                {
                    let split = js.shared.borrow().contains_key("local:%split");
                    out.push(if split {
                        Scheme::Bearer
                    } else {
                        Scheme::Header("Authorization".to_owned())
                    });
                }
            }
            Slot::Header if is_credential(&read.name) => {
                others.push(Scheme::Header(read.name.clone()));
            }
            Slot::Cookie if is_credential(&read.name) => {
                others.push(Scheme::Cookie(read.name.clone()));
            }
            Slot::Query if is_credential(&read.name) => {
                others.push(Scheme::Query(read.name.clone()));
            }
            _ => {}
        }
    }
    // Without this the caller gets a 401, whatever it is called.
    if others.is_empty() && out.is_empty() {
        others.extend(record.guards.iter().cloned());
    }
    for scheme in others {
        if !out.contains(&scheme) {
            out.push(scheme);
        }
    }
    out
}

fn is_credential(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "token",
        "key",
        "auth",
        "secret",
        "session",
        "sid",
        "jwt",
        "signature",
        "password",
        "credential",
        "passwd",
        "ticket",
    ]
    .iter()
    .any(|w| low.contains(w))
        && !low.contains("idempotency")
        && !low.contains("csrf")
        && !low.contains("xsrf")
}

pub(super) fn sounds_like_login(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "auth",
        "jwt",
        "passport",
        "login",
        "loggedin",
        "guard",
        "permission",
        "role",
        "acl",
        "clerk",
        "token",
        "oidc",
        "keycloak",
        "okta",
        "cognito",
        "protect",
        "secure",
        "verify",
        "apikey",
        "api-key",
        "admin",
        "session",
        "casl",
        "ability",
        "restrict",
    ]
    .iter()
    .any(|w| low.contains(w))
        && !low.contains("author ")
}

/// Libraries whose middleware has nothing to do with a login.
const HARMLESS: &[&str] = &[
    "express",
    "cors",
    "helmet",
    "morgan",
    "compression",
    "body-parser",
    "cookie-parser",
    "multer",
    "express-rate-limit",
    "rate-limiter-flexible",
    "express-slow-down",
    "hpp",
    "express-validator",
    "celebrate",
    "method-override",
    "response-time",
    "serve-static",
    "serve-favicon",
    "serve-index",
    "connect-timeout",
    "errorhandler",
    "express-winston",
    "winston",
    "pino-http",
    "express-pino-logger",
    "koa-logger",
    "koa-bodyparser",
    "koa-body",
    "@koa/bodyparser",
    "@koa/cors",
    "koa-cors",
    "@koa/multer",
    "koa-multer",
    "koa-helmet",
    "koa-compress",
    "koa-static",
    "koa-views",
    "koa-json",
    "koa-conditional-get",
    "koa-etag",
    "koa-ratelimit",
    "koa-response-time",
    "koa-pino-logger",
    "koa-convert",
    "koa-onerror",
    "express-fileupload",
    "express-async-errors",
    "express-async-handler",
    "express-status-monitor",
    "express-prom-bundle",
    "express-http-context",
    "express-request-id",
    "express-useragent",
    "express-mongo-sanitize",
    "xss-clean",
    "i18next-http-middleware",
    "nocache",
    "restify",
    "http-proxy-middleware",
    "express-http-proxy",
    "csurf",
    "csrf",
    "lusca",
    "connect-flash",
    "express-flash",
    "@sentry/node",
    "@sentry/express",
    "prom-client",
    "swagger-ui-express",
    "@fastify/cors",
    "@fastify/helmet",
    "@fastify/multipart",
    "@fastify/rate-limit",
    "elysia",
    "@elysiajs/cors",
    "@elysiajs/swagger",
    "@elysiajs/openapi",
    "@elysiajs/static",
    "@hono/zod-validator",
    "@hono/standard-validator",
    "@hono/swagger-ui",
    "@hono/node-server",
    "@hono/zod-openapi",
    "@hono/typebox-validator",
    "@hono/valibot-validator",
    "@hono/arktype-validator",
    "hono-openapi",
    "hono-openapi/zod",
    "hono-rate-limiter",
    "@adonisjs/core",
    "@adonisjs/cors",
    "@adonisjs/shield",
    "@adonisjs/static",
    "@adonisjs/vite",
    "@adonisjs/inertia",
    "@adonisjs/session",
    "@hono/sentry",
    "@hono/prometheus",
    "@scalar/hono-api-reference",
    "express-joi-validation",
    "zod-express-middleware",
    "on-headers",
    "dd-trace",
    "express-list-endpoints",
    "h3",
    "nitropack",
    "nuxt",
    "koa-range",
    "koa-send",
    "koa-session-ratelimit",
    "raw-body",
    "webpack-dev-middleware",
    "webpack-hot-middleware",
    "vite",
    "connect-history-api-fallback",
];

impl Js {
    /// Follow one piece of middleware.
    pub fn pass(&self, val: &Val, family: &'static str, reads: bool, way: &mut Way) {
        self.deeper((), || self.pass_in(val, family, reads, way))
    }

    fn pass_in(&self, val: &Val, family: &'static str, reads: bool, way: &mut Way) {
        match val {
            Val::Nothing | Val::Null | Val::Bool(_) => {}
            Val::List(_) => {
                for one in flat(std::slice::from_ref(val)) {
                    self.pass(&one, family, reads, way);
                }
            }
            Val::OneOf(all) => {
                // Only one of them runs; what both ask for is not certain.
                let mut logins = Vec::new();
                for one in all.iter() {
                    let mut own = Way {
                        session: way.session.clone(),
                        offered: way.offered.clone(),
                        ..Way::default()
                    };
                    self.pass(one, family, reads, &mut own);
                    let own_way = if own.guessed {
                        Auth::Unknown
                    } else {
                        Auth::None
                    };
                    logins.push(own.auth.clone().unwrap_or(own_way));
                    way.record.absorb(own.record);
                }
                if logins.iter().any(|a| !matches!(a, Auth::None)) {
                    way.add(Auth::Unknown);
                }
            }
            Val::Func(func) => self.pass_func(func, family, reads, way),
            Val::Class(class) => self.pass_class(class, None, family, reads, way),
            Val::Inst(inst) => {
                let class = Rc::clone(&inst.class);
                self.pass_class(&class, Some(val.clone()), family, reads, way);
            }
            Val::Sym(_) => self.pass_library(val, family, reads, way),
            Val::Map(map) => {
                if let Some(some) = map.get("%some") {
                    self.pass_some(&some.items(), family, reads, way);
                    return;
                }
                let Some(all) = map.get("%all") else { return };
                let now = self.method_now();
                let other = map.get("%only").is_some_and(|m| {
                    !m.items()
                        .iter()
                        .any(|m| m.as_str().as_deref() == now.as_deref())
                });
                if other || map.get("%except").is_some_and(|c| self.excepted(&c)) {
                    return;
                }
                self.pass(&all, family, reads, way);
            }
            _ => {}
        }
    }

    /// One of several logins is enough.
    fn pass_some(&self, all: &[Val], family: &'static str, reads: bool, way: &mut Way) {
        let mut ways: Vec<Vec<Scheme>> = Vec::new();
        let mut open = false;
        let mut unknown = false;
        for one in all {
            let mut own = Way {
                session: way.session.clone(),
                ..Way::default()
            };
            self.pass(one, family, reads, &mut own);
            match own.finish() {
                Auth::Schemes { any_of, optional } => {
                    open |= optional;
                    ways.extend(any_of);
                }
                Auth::None => open = true,
                Auth::Unknown => unknown = true,
            }
            way.record.absorb(own.record);
        }
        if unknown {
            way.add(Auth::Unknown);
        } else if !ways.is_empty() {
            way.add(Auth::Schemes {
                any_of: ways,
                optional: open,
            });
        }
    }

    /// Whether the path of this operation is one the middleware leaves out.
    fn excepted(&self, condition: &Val) -> bool {
        let path = self
            .shared
            .borrow()
            .get("local:%path")
            .and_then(Val::as_str);
        let Some(path) = path else { return false };
        condition.items().iter().any(|one| match one {
            Val::Str(over) => {
                let open = over.ends_with('*');
                let same = |t: &str| t.split('/').filter(|s| !s.is_empty()).count();
                crate::langs::script::graph::covers(over, &path)
                    && (open || same(over) == same(&path))
            }
            Val::Func(_) => {
                let args = vec![Val::http(Http::Context("hono"))];
                self.call_val(one, args, None).truthy() == Some(true)
            }
            _ => false,
        })
    }

    /// What a login library answers a caller it does not know.
    fn turned_out(&self, pkg: &str, way: &mut Way) {
        let record = self.recorded(|| match pkg {
            "express-basic-auth" => {
                let page = Some("text/html".to_owned());
                self.note(|r| r.reply(Some(401), page, Some(string_schema())));
            }
            "@fastify/bearer-auth" => {
                let body = json!({
                    "type": "object",
                    "properties": {"error": {"type": "string"}},
                    "required": ["error"],
                });
                let mime = Some("application/json".to_owned());
                self.note(|r| r.reply(Some(401), mime, Some(body)));
            }
            "hono/basic-auth" | "hono/bearer-auth" | "hono/jwt" | "hono/jwk" => {
                let err = Val::call(
                    Val::ext("hono/http-exception", &["HTTPException"]),
                    vec![Val::Num(401.0)],
                    Vec::new(),
                    None,
                );
                self.failed_by(401, Some(&err));
            }
            // These hand an error on to the framework.
            "koa-jwt" | "express-jwt" | "@fastify/basic-auth" | "koa-basic-auth" => {
                self.failed(401)
            }
            _ => self.note(|r| r.reply(Some(401), None, Some(unknown_schema()))),
        });
        way.record.replies.extend(record.replies);
    }

    /// Whether a function is one Express only calls after an error.
    pub fn on_error(&self, val: &Val) -> bool {
        matches!(val, Val::Func(func) if self.params_of(&func.nd).len() == 4)
    }

    fn pass_func(&self, func: &Rc<Func>, family: &'static str, reads: bool, way: &mut Way) {
        // Error handlers of Express only run after an error.
        if family == "express" && self.params_of(&func.nd).len() == 4 {
            return;
        }
        self.take_path_open();
        let mut record = self.recorded(|| {
            let done = self.call_func(func, self.exchange(family), None, None);
            if !matches!(family, "express" | "koa" | "restify") && !done.is_nothing() {
                self.reply_middleware(&done);
            }
        });
        if family == "koa" && !record.status_open {
            for reply in &mut record.replies {
                reply.status = reply.status.or(Some(200));
            }
        }
        if self.take_path_open() {
            self.by_path(way, record, &func.name, reads);
        } else {
            way.follow(self, record, &func.name, reads);
        }
    }

    /// What router.param('id', ..) runs before the handlers of a path with it.
    pub fn pass_params(
        &self,
        chain: &[Rc<super::super::script::graph::Router>],
        path: &str,
        family: &'static str,
        way: &mut Way,
    ) {
        for name in super::ops::names_of(path) {
            for router in chain {
                let given = router.prop(&format!("param:{name}")).map(|l| l.items());
                for hook in given.unwrap_or_default() {
                    if !matches!(hook, Val::Func(_)) {
                        self.pass(&hook, family, true, way);
                        continue;
                    }
                    let value = self.field(Slot::Path, &name);
                    let mut args = self.exchange(family);
                    if family == "koa" {
                        args.insert(0, value);
                    } else {
                        args.extend([value, Val::str(&name)]);
                    }
                    self.pass_hook(&hook, &args, family, way);
                }
            }
        }
    }

    /// Code that looks at the path to tell who may pass, for a path of which
    /// not enough is known.
    fn by_path(&self, way: &mut Way, record: Record, name: &str, reads: bool) {
        let mut own = Way {
            session: way.session.clone(),
            ..Way::default()
        };
        own.follow(self, record, name, reads);
        if own.auth.is_none() && own.guessed
            || matches!(own.auth, Some(Auth::Schemes { .. } | Auth::Unknown))
        {
            way.add(Auth::Unknown);
            way.record
                .remark("Middleware decides by the path who may call this.");
            own.record.replies.clear();
        }
        way.offer(&own.offered);
        way.record.absorb(own.record);
    }

    /// Middleware bound by its file or by name, run with arguments of its own.
    pub fn pass_hook(&self, hook: &Val, args: &[Val], family: &'static str, way: &mut Way) {
        self.deeper((), || self.pass_hook_in(hook, args, family, way))
    }

    fn pass_hook_in(&self, hook: &Val, args: &[Val], family: &'static str, way: &mut Way) {
        let hook = match hook {
            // () => import('#middleware/auth')
            Val::Func(func) if family == "adonis" && self.params_of(&func.nd).is_empty() => {
                self.call_func(func, Vec::new(), None, None)
            }
            other => other.clone(),
        };
        let hook = match &hook {
            Val::Module(id) => self.export_of(*id, "default").unwrap_or(hook.clone()),
            other => other.clone(),
        };
        match &hook {
            Val::Func(func) => {
                self.take_path_open();
                let record = self.recorded(|| {
                    let done = self.call_func(func, args.to_vec(), None, None);
                    self.reply_middleware(&done);
                });
                if self.take_path_open() {
                    self.by_path(way, record, &func.name, false);
                } else {
                    way.follow(self, record, &func.name, false);
                }
            }
            Val::Class(class) if family == "adonis" => {
                if self.adonis_auth(class, args.last(), way) {
                    return;
                }
                let Some(func) = class.find_method("handle") else {
                    return;
                };
                let this = self.stand_in(class);
                let record = self.recorded(|| {
                    let done = self.call_func(&func, args.to_vec(), Some(this), None);
                    self.reply_middleware(&done);
                });
                way.follow(self, record, &class.name, false);
            }
            Val::Sym(_) => {
                // defineEventHandler(fn), sequence(a, b)
                let inner = hook
                    .as_call()
                    .map(|(_, args, _)| flat(args))
                    .unwrap_or_default();
                if inner.is_empty() {
                    self.pass(&hook, family, false, way);
                }
                for one in inner {
                    let one = one.entry("handler").unwrap_or(one);
                    self.pass_hook(&one, args, family, way);
                }
            }
            _ => {}
        }
    }

    /// Middleware that returns an answer instead of going on.
    fn reply_middleware(&self, done: &Val) {
        for one in match done {
            Val::OneOf(all) => all.to_vec(),
            other => vec![other.clone()],
        } {
            if one.entry("%reply").is_some() || self.error_status(&one).is_some() {
                self.reply_value(&one, 200);
            }
        }
    }

    pub fn pass_class(
        &self,
        class: &Rc<Class>,
        this: Option<Val>,
        family: &'static str,
        reads: bool,
        way: &mut Way,
    ) {
        let found = ["use", "handle", "intercept", "middleware", "canActivate"]
            .iter()
            .find_map(|n| class.find_method(n));
        let Some(func) = found else {
            if sounds_like_login(&class.name) {
                way.add(Auth::Unknown);
            }
            return;
        };
        let this = this.unwrap_or_else(|| self.stand_in(class));
        let record = self.recorded(|| {
            self.call_func(&func, self.exchange(family), Some(this), None);
        });
        way.follow(self, record, &class.name, reads);
    }

    /// An instance with values of the declared types for its constructor.
    pub fn stand_in(&self, class: &Rc<Class>) -> Val {
        let key = format!("instance:{}", Val::Class(Rc::clone(class)).address());
        if let Some(known) = self.shared.borrow().get(&key).cloned() {
            return known;
        }
        let ctor = class.find_method("constructor");
        let args = match &ctor {
            Some(ctor) => self
                .params_of(&ctor.nd)
                .iter()
                .map(|p| match &p.ty {
                    Some(ty) => Val::typed(self.type_here(ty, &ctor.scope), Some(ty)),
                    None => Val::opaque(None),
                })
                .collect(),
            None => Vec::new(),
        };
        // Building it must not count as part of a handler.
        let records = self.records.replace(Vec::new());
        let made = self.instance(class, args, None);
        self.records.replace(records);
        self.shared.borrow_mut().insert(key, made.clone());
        made
    }

    /// The arguments a framework calls handlers and middleware with.
    pub fn exchange(&self, family: &'static str) -> Vec<Val> {
        let request = |f| Val::http(Http::Request(f));
        let response = |f| Val::http(Http::Response(f));
        let context = |f| Val::http(Http::Context(f));
        let next = || Val::http(Http::Next);
        match family {
            "koa" => vec![context("koa"), next()],
            "hono" => vec![context("hono"), next()],
            "fastify" => vec![request("fastify"), response("fastify"), next()],
            "hapi" => vec![request("hapi"), response("hapi")],
            "nitro" => vec![context("event"), next()],
            "elysia" => vec![context("elysia")],
            "svelte" => vec![context("svelte")],
            "remix" => vec![context("remix")],
            "adonis" => vec![context("adonis"), next()],
            "next" => vec![
                request("fetch"),
                Val::map(vec![("params".to_owned(), Val::http(Http::Params))]),
            ],
            "restify" => vec![request("restify"), response("restify"), next()],
            _ => vec![request("express"), response("express"), next()],
        }
    }

    fn pass_library(&self, val: &Val, family: &'static str, reads: bool, way: &mut Way) {
        // Validators say something about the request.
        if self.pass_validator(val, way) {
            return;
        }
        let words = val.words();
        if let Some(auth) = self.library_login(val, way) {
            if !matches!(auth, Auth::None) {
                way.add(auth);
            }
            return;
        }
        // asyncHandler(async (req, res) => ...)
        if let Some((_, args, _)) = val.as_call() {
            let inner: Vec<Val> = flat(args)
                .into_iter()
                .filter(|a| matches!(a, Val::Func(_)) || a.as_call().is_some())
                .collect();
            if !inner.is_empty() && !is_harmless(val) {
                for one in inner {
                    self.pass(&one, family, reads, way);
                }
                return;
            }
        }
        if is_harmless(val) {
            return;
        }
        // Built by code of the repository that could not be followed, or by a
        // library that is not known here.
        way.add(Auth::Unknown);
        let text = if words.is_empty() {
            "middleware".to_owned()
        } else {
            words
        };
        way.record
            .remark(&format!("What {} checks is not known.", text.trim()));
    }

    /// Middleware of known libraries that ask for a login. Auth::None for one
    /// that is known not to.
    fn library_login(&self, val: &Val, way: &mut Way) -> Option<Auth> {
        let (pkg, name) = val.origin()?;
        let (pkg, name) = (pkg.to_owned(), name);
        let last = name.rsplit('.').next().unwrap_or(&name).to_owned();
        let args: Vec<Val> = val
            .as_call()
            .map(|(_, args, _)| args.to_vec())
            .unwrap_or_default();
        let options = args.first().cloned().unwrap_or(Val::Nothing);
        let bearer = || any(&[Scheme::Bearer], false);
        Some(match pkg.as_str() {
            "express-session"
            | "koa-session"
            | "koa-generic-session"
            | "@fastify/session"
            | "@fastify/secure-session"
            | "@fastify/cookie" => {
                let name = options
                    .entry("name")
                    .or_else(|| options.entry("key"))
                    .and_then(|n| n.as_str());
                way.session = Some(name.unwrap_or_else(|| {
                    if pkg == "express-session" {
                        "connect.sid"
                    } else {
                        "koa.sess"
                    }
                    .to_owned()
                }));
                Auth::None
            }
            p if p.starts_with("remix/") || p.starts_with("@remix-run/") => {
                if last == "session" {
                    let cookie = options
                        .as_call()
                        .and_then(|(_, a, _)| a.first().and_then(Val::as_str))
                        .or_else(|| options.entry("name").and_then(|n| n.as_str()));
                    way.session = cookie.or(way.session.take());
                    way.record.session = true;
                } else {
                    self.fetch_login(&last, &args, way);
                }
                Auth::None
            }
            "cookie-session" => {
                let name = options.entry("name").and_then(|n| n.as_str());
                way.session = Some(name.unwrap_or_else(|| "session".to_owned()));
                Auth::None
            }
            "passport" | "koa-passport" | "@fastify/passport" => {
                if !matches!(last.as_str(), "authenticate" | "authorize") {
                    return Some(Auth::None);
                }
                let mut all: Vec<Auth> = Vec::new();
                for strategy in options.items() {
                    let Some(name) = strategy.as_str() else {
                        return Some(Auth::Unknown);
                    };
                    let known = self
                        .shared
                        .borrow()
                        .get(&format!("passport:{name}"))
                        .cloned();
                    all.push(match known {
                        Some(strategy) => self.strategy_login(&strategy, way),
                        None => Auth::Unknown,
                    });
                }
                alternatives(all)
            }
            "express-jwt" | "koa-jwt" | "restify-jwt-community" => {
                if last == "requireScope" {
                    return Some(Auth::None);
                }
                let (inner, unless) = without_unless(val);
                let options = inner
                    .as_call()
                    .and_then(|(_, a, _)| a.first().cloned())
                    .unwrap_or(options);
                let mut schemes = vec![Scheme::Bearer];
                if let Some(cookie) = options.entry("cookie").and_then(|c| c.as_str()) {
                    schemes.push(Scheme::Cookie(cookie));
                }
                if let Some(Val::Func(func)) = options.entry("getToken") {
                    let family = if pkg == "koa-jwt" { "koa" } else { "express" };
                    let mut record = self.recorded(|| {
                        self.call_func(&func, self.exchange(family), None, None);
                    });
                    record.denies = true;
                    let found = credentials(self, &record);
                    if !found.is_empty() {
                        schemes = found;
                    }
                }
                let optional =
                    matches!(options.entry("credentialsRequired"), Some(Val::Bool(false)))
                        || options
                            .entry("passthrough")
                            .is_some_and(|v| v.truthy() == Some(true));
                if let Some(rule) = unless {
                    if self.spared(&rule) {
                        return Some(Auth::None);
                    }
                }
                if optional {
                    way.offer(&schemes);
                    return Some(Auth::None);
                }
                self.turned_out(&pkg, way);
                any(&schemes, false)
            }
            "express-oauth2-jwt-bearer" => match last.as_str() {
                "auth" => {
                    let open = matches!(options.entry("authRequired"), Some(Val::Bool(false)));
                    if open {
                        way.offer(&[Scheme::Bearer]);
                        Auth::None
                    } else {
                        bearer()
                    }
                }
                _ => Auth::None,
            },
            "express-openid-connect" => match last.as_str() {
                "auth" if matches!(options.entry("authRequired"), Some(Val::Bool(false))) => {
                    way.session = Some("appSession".to_owned());
                    Auth::None
                }
                "auth" | "requiresAuth" | "claimEquals" | "claimIncludes" | "claimCheck" => {
                    any(&[Scheme::Cookie("appSession".to_owned())], false)
                }
                _ => Auth::None,
            },
            "connect-ensure-login" => match &way.session {
                Some(cookie) => any(&[Scheme::Cookie(cookie.clone())], false),
                None => Auth::Unknown,
            },
            "express-basic-auth"
            | "koa-basic-auth"
            | "@fastify/basic-auth"
            | "http-auth"
            | "http-auth-connect"
            | "hono/basic-auth"
            | "nestjs-basic-auth" => {
                self.turned_out(&pkg, way);
                any(&[Scheme::Basic], false)
            }
            "hono/bearer-auth"
            | "@fastify/bearer-auth"
            | "hono/jwt"
            | "hono/jwk"
            | "express-bearer-token" => {
                if pkg == "express-bearer-token" {
                    way.offer(&[Scheme::Bearer]);
                    return Some(Auth::None);
                }
                let mut schemes = vec![Scheme::Bearer];
                if let Some(cookie) = options.entry("cookie") {
                    // With a cookie Hono looks there instead.
                    if let Some(name) = cookie
                        .as_str()
                        .or_else(|| cookie.entry("key").and_then(|k| k.as_str()))
                    {
                        schemes = vec![Scheme::Cookie(name)];
                    }
                }
                let header = options.entry("headerName").and_then(|h| h.as_str());
                if let Some(name) = header.filter(|h| !h.eq_ignore_ascii_case("authorization")) {
                    schemes = vec![Scheme::Header(name)];
                }
                self.turned_out(&pkg, way);
                any(&schemes, false)
            }
            "@fastify/auth" => {
                let options = args.get(1).cloned().unwrap_or(Val::Nothing);
                let together = options
                    .entry("relation")
                    .and_then(|r| r.as_str())
                    .is_some_and(|r| r == "and");
                let mut all = Vec::new();
                let checks = args.first().map(Val::items).unwrap_or_default();
                for check in checks {
                    let mut own = Way {
                        session: way.session.clone(),
                        ..Way::default()
                    };
                    self.pass(&check, "fastify", true, &mut own);
                    all.push(own.finish());
                    way.record.absorb(own.record);
                }
                if together {
                    all.into_iter().fold(Auth::None, both)
                } else {
                    alternatives(all)
                }
            }
            // csrf protection and the like share words with logins.
            _ if is_harmless(val) => Auth::None,
            _ => return None,
        })
    }

    /// .unless({ path: [...] }) leaves some paths out.
    fn spared(&self, rule: &Val) -> bool {
        let Some(Val::Str(path)) = self.shared.borrow().get("local:%path").cloned() else {
            return false;
        };
        let method = self.method.borrow().clone();
        for item in rule.entry("path").map(|p| p.items()).unwrap_or_default() {
            let (path_rule, methods) = match &item {
                Val::Map(_) => (
                    item.entry("url").or_else(|| item.entry("path")),
                    item.entry("methods").map(|m| m.items()).unwrap_or_default(),
                ),
                other => (Some(other.clone()), Vec::new()),
            };
            let fits = match path_rule {
                Some(Val::Str(rule)) => rule == path,
                Some(Val::Regex(rule)) => {
                    crate::langs::script::pattern::found(&rule, &path) == Some(true)
                }
                _ => false,
            };
            let right = methods.is_empty()
                || methods
                    .iter()
                    .filter_map(Val::as_str)
                    .any(|m| Some(m.to_uppercase()) == method);
            if fits && right {
                return true;
            }
        }
        false
    }

    /// The login a passport strategy asks for.
    pub fn strategy_login(&self, strategy: &Val, way: &mut Way) -> Auth {
        self.deeper(Auth::Unknown, || self.strategy_login_in(strategy, way))
    }

    fn strategy_login_in(&self, strategy: &Val, way: &mut Way) -> Auth {
        let args = match strategy {
            Val::Inst(_) => {
                return match strategy.entry("%base") {
                    Some(base) => self.strategy_login(&base, way),
                    None => Auth::Unknown,
                }
            }
            other => other
                .as_call()
                .map(|(_, args, _)| args.to_vec())
                .unwrap_or_default(),
        };
        let options = args.first().cloned().unwrap_or(Val::Nothing);
        let field = |key: &str, default: &str| {
            options
                .entry(key)
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| default.to_owned())
        };
        let Some(name) = strategy_name(strategy) else {
            return Auth::Unknown;
        };
        match name.as_str() {
            "jwt" => match options.entry("jwtFromRequest") {
                Some(from) => {
                    let schemes = self.extractor(&from);
                    if schemes.is_empty() {
                        Auth::Unknown
                    } else {
                        any(&schemes, false)
                    }
                }
                None => Auth::Unknown,
            },
            "basic" => any(&[Scheme::Basic], false),
            "bearer" => any(&[Scheme::Bearer], false),
            "headerapikey" => {
                let header = options
                    .entry("header")
                    .and_then(|h| h.as_str())
                    .unwrap_or_else(|| "X-Api-Key".to_owned());
                any(&[Scheme::Header(header)], false)
            }
            "token" => any(&[Scheme::Header(field("tokenHeader", "token"))], false),
            "cookie" => any(&[Scheme::Cookie(field("cookieName", "token"))], false),
            // This is where someone logs in, with a name and a password.
            "local" => {
                let user = field("usernameField", "username");
                let word = field("passwordField", "password");
                way.record.read(Slot::Body, &user, string_schema(), true);
                way.record.read(Slot::Body, &word, string_schema(), true);
                way.record.denies = false;
                way.record.reply(Some(401), None, Some(unknown_schema()));
                Auth::None
            }
            "anonymous" => Auth::None,
            "custom" | "digest" => Auth::Unknown,
            // Logging in at another site starts and ends here.
            _ => {
                way.record.reply(Some(302), None, None);
                Auth::None
            }
        }
    }

    /// Where a passport-jwt extractor takes the token from.
    fn extractor(&self, from: &Val) -> Vec<Scheme> {
        self.deeper(Vec::new(), || self.extractor_in(from))
    }

    fn extractor_in(&self, from: &Val) -> Vec<Scheme> {
        if let Val::Func(func) = from {
            let mut record = self.recorded(|| {
                self.call_func(func, self.exchange("express"), None, None);
            });
            record.denies = true;
            return credentials(self, &record);
        }
        let Some((of, args, _)) = from.as_call() else {
            return Vec::new();
        };
        let Some((_, name)) = of.ext_name() else {
            return Vec::new();
        };
        let first = args.first().and_then(Val::as_str);
        match (name.rsplit('.').next().unwrap_or(&name), first) {
            ("fromAuthHeaderAsBearerToken", _) => vec![Scheme::Bearer],
            ("fromAuthHeaderWithScheme" | "fromAuthHeader", scheme) => {
                if scheme.is_some_and(|s| s.eq_ignore_ascii_case("bearer")) {
                    vec![Scheme::Bearer]
                } else {
                    vec![Scheme::Header("Authorization".to_owned())]
                }
            }
            ("fromHeader", Some(name)) => vec![Scheme::Header(name)],
            ("fromUrlQueryParameter", Some(name)) => vec![Scheme::Query(name)],
            ("fromExtractors", _) => {
                let mut out = Vec::new();
                for one in args.first().map(Val::items).unwrap_or_default() {
                    for scheme in self.extractor(&one) {
                        if !out.contains(&scheme) {
                            out.push(scheme);
                        }
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    // ----- Validators and body readers -----

    /// Middleware that describes the request. True when it was one.
    fn pass_validator(&self, val: &Val, way: &mut Way) -> bool {
        // validate(schema) given as a list of checks
        let Some((of, args, _)) = val.as_call() else {
            return self.pass_chain(val, way);
        };
        let Some((pkg, name)) = val.origin() else {
            return false;
        };
        let (pkg, name) = (pkg.to_owned(), name);
        let last = name.rsplit('.').next().unwrap_or(&name).to_owned();
        let member = of.as_member().map(|(_, m)| m.to_owned());
        match pkg.as_str() {
            "express-validator" | "express-validator/check" => self.pass_chain(val, way),
            "celebrate" if last == "celebrate" => {
                let Some(table) = args.first() else {
                    return true;
                };
                let record = self.recorded(|| self.check_table(table));
                way.record.absorb(record);
                way.record.reply(Some(400), None, Some(unknown_schema()));
                true
            }
            "zod-express-middleware" | "express-zod-safe" => {
                let record = self.recorded(|| {
                    if let Some(table) = args.first() {
                        self.check_table(table);
                    }
                });
                way.record.absorb(record);
                way.record.reply(Some(400), None, Some(unknown_schema()));
                true
            }
            "express-joi-validation" => {
                let part = member.as_deref().and_then(part_named);
                if let (Some(part), Some(schema)) = (part, args.first()) {
                    let record = self.recorded(|| {
                        if let Some((schema, required)) = self.built_schema(schema) {
                            self.check_part(&part, schema, required);
                        }
                    });
                    way.record.absorb(record);
                }
                true
            }
            "@hono/zod-validator"
            | "@hono/standard-validator"
            | "hono/validator"
            | "hono/handler"
            | "@hono/typebox-validator"
            | "@hono/valibot-validator"
            | "@hono/arktype-validator"
            | "hono-openapi"
            | "hono-openapi/zod"
            | "hono-openapi/valibot"
            | "hono-openapi/typebox"
            | "hono-openapi/arktype"
            | "@hono/effect-validator" => {
                let target = args.first().and_then(Val::as_str);
                let (Some(target), Some(check)) = (target, args.get(1)) else {
                    return true;
                };
                let Some(part) = part_named(&target) else {
                    return true;
                };
                let mut result = None;
                let record = self.recorded(|| {
                    result = match self.built_schema(check) {
                        Some((schema, _)) => {
                            self.check_part(&part, schema.clone(), true);
                            Some(Val::shaped(schema))
                        }
                        None if check.is_callable() => {
                            let given =
                                vec![Val::http(part.clone()), Val::http(Http::Context("hono"))];
                            // What it refuses it answers by itself.
                            let mut kept = Vec::new();
                            for one in match self.call_val(check, given, None) {
                                Val::OneOf(all) => all.to_vec(),
                                other => vec![other],
                            } {
                                if one.entry("%reply").is_some() {
                                    self.reply_value(&one, 200);
                                } else {
                                    kept.push(one);
                                }
                            }
                            Some(Val::one_of(kept))
                        }
                        None => None,
                    };
                    if matches!(part, Http::Body | Http::Form) {
                        let what = if part == Http::Body {
                            "Malformed JSON in request body"
                        } else {
                            "Malformed FormData request."
                        };
                        let message = Val::map(vec![("message".to_owned(), Val::str(what))]);
                        self.thrown(&Val::call(
                            Val::ext("hono/http-exception", &["HTTPException"]),
                            vec![Val::Num(400.0), message],
                            Vec::new(),
                            None,
                        ));
                    }
                });
                if let Some(result) = result {
                    self.shared
                        .borrow_mut()
                        .insert(format!("local:valid:{target}"), result);
                }
                way.record.absorb(record);
                if !check.is_callable() {
                    let own = args.get(2).filter(|hook| hook.is_callable());
                    let refused = self.recorded(|| self.refused_by(&pkg, own, &part));
                    way.record.absorb(refused);
                }
                true
            }
            // Checks one parameter of the path; it asks for no login.
            "@koa/router" | "koa-router" if last == "createParameterValidationMiddleware" => {
                let options = args.get(2).cloned().unwrap_or(Val::Nothing);
                let name = args.first().and_then(Val::as_str).unwrap_or_default();
                let schema = match args.get(1) {
                    Some(Val::Regex(rule)) => super::paths::regex_schema(rule),
                    _ => None,
                };
                let record = self.recorded(|| {
                    if let Some(schema) = schema {
                        self.note(|r| r.read(Slot::Path, &name, schema, true));
                    }
                    let error = match options.entry("createError") {
                        Some(own) => {
                            let text = Val::shaped(json!({"type": "string"}));
                            self.call_val(&own, vec![Val::str(&name), text], None)
                        }
                        None => Val::call(
                            Val::ext("http-errors", &["createError"]),
                            vec![
                                options.entry("status").unwrap_or(Val::Num(400.0)),
                                options
                                    .entry("message")
                                    .unwrap_or_else(|| Val::shaped(json!({"type": "string"}))),
                            ],
                            Vec::new(),
                            None,
                        ),
                    };
                    self.thrown(&error);
                });
                way.record.absorb(record);
                true
            }
            "multer" | "@koa/multer" | "koa-multer" | "fastify-multer" => {
                let file = json!({"type": "string", "format": "binary"});
                let first = args.first();
                let mut add = |name: &str, many: bool| {
                    let schema = if many {
                        json!({"type": "array", "items": file.clone()})
                    } else {
                        file.clone()
                    };
                    way.record.read(Slot::Form, name, schema, false);
                };
                match (member.as_deref(), first) {
                    (Some("single"), Some(Val::Str(name))) => add(name, false),
                    (Some("array"), Some(Val::Str(name))) => add(name, true),
                    (Some("fields"), Some(list)) => {
                        for field in list.items() {
                            let one = field.entry("maxCount").and_then(|m| m.as_int()) == Some(1);
                            if let Some(name) = field.entry("name").and_then(|n| n.as_str()) {
                                add(&name, !one);
                            }
                        }
                    }
                    (Some("any" | "none"), _) => {
                        way.record.body("multipart/form-data", unknown_schema());
                    }
                    _ => {}
                }
                self.shared
                    .borrow_mut()
                    .insert("local:%multipart".to_owned(), Val::Bool(true));
                true
            }
            "koa-bodyparser" | "@koa/bodyparser" | "koa-body" | "koa-better-body" => {
                let options = args.first();
                let types = options
                    .and_then(|o| o.entry("enableTypes"))
                    .map(|t| t.items());
                let form =
                    types.is_none_or(|t| t.iter().any(|t| t.as_str().as_deref() == Some("form")));
                let parts = options
                    .and_then(|o| o.entry("multipart"))
                    .is_some_and(|m| m.truthy() != Some(false));
                let mut mimes = Vec::new();
                if form {
                    mimes.push("application/x-www-form-urlencoded");
                }
                if parts {
                    mimes.push("multipart/form-data");
                }
                self.also_forms(&mimes);
                true
            }
            "restify" if last == "bodyParser" => {
                self.also_forms(&["application/x-www-form-urlencoded", "multipart/form-data"]);
                true
            }
            "restify" if last == "urlEncodedBodyParser" => {
                self.also_forms(&["application/x-www-form-urlencoded"]);
                true
            }
            "express" | "body-parser" => {
                match last.as_str() {
                    "urlencoded" => {
                        self.also_forms(&["application/x-www-form-urlencoded"]);
                        None
                    }
                    "raw" => self.shared.borrow_mut().insert(
                        "local:%body".to_owned(),
                        Val::str("application/octet-stream"),
                    ),
                    "text" => self
                        .shared
                        .borrow_mut()
                        .insert("local:%body".to_owned(), Val::str("text/plain")),
                    _ => None,
                };
                true
            }
            _ => false,
        }
    }

    /// { body: schema, query: schema } by the names of the parts.
    pub fn check_table(&self, table: &Val) {
        for (key, schema) in table.entries() {
            // Segments.BODY keeps its own name.
            let word = key.rsplit('.').next().unwrap_or(&key).to_owned();
            let Some(part) = part_named(&word) else {
                continue;
            };
            let found = match &schema {
                Val::Map(_) => self.table_schema(&schema).map(|s| (s, true)),
                other => self.built_schema(other),
            };
            if let Some((schema, required)) = found {
                self.check_part(&part, schema, required);
            }
        }
    }

    /// body('email').isEmail().optional() of express-validator.
    fn pass_chain(&self, val: &Val, way: &mut Way) -> bool {
        let Some(("express-validator" | "express-validator/check", start)) = val.origin() else {
            return false;
        };
        let mut calls: Vec<(String, Vec<Val>)> = Vec::new();
        let mut at = val.clone();
        while let Some((of, args, _)) = at
            .as_call()
            .map(|(o, a, n)| (o.clone(), a.to_vec(), n.len()))
        {
            match of.as_member() {
                Some((inner, name)) => {
                    calls.push((name.to_owned(), args));
                    at = inner.clone();
                }
                None => {
                    calls.push((String::new(), args));
                    break;
                }
            }
        }
        calls.reverse();
        let start = start.rsplit('.').next().unwrap_or(&start).to_owned();
        let Some((_, first)) = calls.first().cloned() else {
            return true;
        };
        way.record.remark("Checked by express-validator.");
        if start == "checkSchema" {
            let slots: Vec<String> = first
                .get(1)
                .map(Val::items)
                .unwrap_or_default()
                .iter()
                .filter_map(Val::as_str)
                .collect();
            for (name, rules) in first.first().map(Val::entries).unwrap_or_default() {
                let places = rules
                    .entry("in")
                    .map(|i| i.items().iter().filter_map(Val::as_str).collect())
                    .unwrap_or_else(|| slots.clone());
                let mut chain = vec![(String::new(), Vec::new())];
                for (rule, options) in rules.entries() {
                    let options = options.entry("options").unwrap_or(options);
                    chain.push((rule, vec![options]));
                }
                let place = places.first().map_or("body", String::as_str);
                self.chain_field(place, &name, &chain[1..], way);
            }
            return true;
        }
        for name in first.first().map(Val::items).unwrap_or_default() {
            if let Some(name) = name.as_str() {
                self.chain_field(&start, &name, &calls[1..], way);
            }
        }
        true
    }

    fn chain_field(&self, place: &str, name: &str, rules: &[(String, Vec<Val>)], way: &mut Way) {
        let slot = match place {
            "param" | "params" => Slot::Path,
            "query" => Slot::Query,
            "header" | "headers" => Slot::Header,
            "cookie" | "cookies" => Slot::Cookie,
            // check() looks everywhere; the body is where fields mostly are,
            // but that would be a guess.
            "check" => {
                way.record
                    .remark(&format!("{name} may come from any part of the request."));
                return;
            }
            _ => Slot::Body,
        };
        let mut schema = json!({"type": "string"});
        let mut required = true;
        for (rule, args) in rules {
            let first = args.first();
            let mut bounds = |low: &str, high: &str| {
                for (key, to) in [("min", low), ("max", high)] {
                    if let Some(n) = first.and_then(|o| o.entry(key)).and_then(|n| n.to_json()) {
                        schema[to] = n;
                    }
                }
            };
            match rule.as_str() {
                "optional" => {
                    required = matches!(first, Some(Val::Bool(false)));
                }
                "isInt" | "toInt" => {
                    bounds("minimum", "maximum");
                    schema["type"] = json!("integer");
                }
                "isFloat" | "isNumeric" | "isDecimal" | "toFloat" => {
                    bounds("minimum", "maximum");
                    schema["type"] = json!("number");
                }
                "isBoolean" | "toBoolean" => schema = json!({"type": "boolean"}),
                "isArray" => schema = json!({"type": "array", "items": unknown_schema()}),
                "isObject" => schema = json!({"type": "object"}),
                "isEmail" => schema["format"] = json!("email"),
                "isURL" => schema["format"] = json!("uri"),
                "isUUID" => schema["format"] = json!("uuid"),
                "isISO8601" | "isRFC3339" => schema["format"] = json!("date-time"),
                "isDate" => schema["format"] = json!("date"),
                "isLength" => bounds("minLength", "maxLength"),
                "isIn" => {
                    let items: Option<Vec<Value>> = first
                        .map(Val::items)
                        .unwrap_or_default()
                        .iter()
                        .map(Val::to_json)
                        .collect();
                    if let Some(items) = items.filter(|i| !i.is_empty()) {
                        schema = super::types::enum_schema(items);
                    }
                }
                _ => {}
            }
        }
        // items.*.name and address.city describe nested values.
        let mut parts: Vec<&str> = name.split('.').collect();
        while parts.len() > 1 {
            let Some(last) = parts.pop() else { break };
            schema = if last == "*" {
                json!({"type": "array", "items": schema})
            } else {
                let mut outer = json!({"type": "object", "properties": {}});
                outer["properties"][last] = schema;
                if required {
                    outer["required"] = json!([last]);
                }
                outer
            };
        }
        let top = parts.first().copied().unwrap_or(name);
        let known = way
            .record
            .reads
            .iter_mut()
            .find(|r| r.slot == slot && r.name == top);
        match known {
            Some(read) => {
                merge_nested(&mut read.schema, schema);
                read.required |= required;
            }
            None => way.record.read(slot, top, schema, required),
        }
    }
}

/// Put two descriptions of parts of the same value together.
fn merge_nested(into: &mut Value, more: Value) {
    let (Some(a), Value::Object(b)) = (into.as_object_mut(), more) else {
        return;
    };
    for (key, val) in b {
        match (a.get_mut(&key), key.as_str()) {
            (Some(Value::Object(props)), "properties") => {
                if let Value::Object(more) = val {
                    for (name, schema) in more {
                        match props.get_mut(&name) {
                            Some(known) => merge_nested(known, schema),
                            None => {
                                props.insert(name, schema);
                            }
                        }
                    }
                }
            }
            (Some(known), "items") => merge_nested(known, val),
            (Some(Value::Array(known)), "required") => {
                for name in val.as_array().cloned().unwrap_or_default() {
                    if !known.contains(&name) {
                        known.push(name);
                    }
                }
            }
            _ => {
                a.insert(key, val);
            }
        }
    }
    // A plain text type was only assumed before.
    a.shift_remove("x-otto-unknown");
}

/// Any one of several logins is enough.
pub(super) fn alternatives(all: Vec<Auth>) -> Auth {
    let mut any_of: Vec<Vec<Scheme>> = Vec::new();
    let mut open = false;
    for auth in all {
        match auth {
            Auth::Unknown => return Auth::Unknown,
            Auth::None => open = true,
            Auth::Schemes {
                any_of: more,
                optional,
            } => {
                open |= optional;
                for set in more {
                    if !any_of.contains(&set) {
                        any_of.push(set);
                    }
                }
            }
        }
    }
    if any_of.is_empty() {
        Auth::None
    } else {
        Auth::Schemes {
            any_of,
            optional: open,
        }
    }
}

fn without_unless(val: &Val) -> (Val, Option<Val>) {
    if let Some((of, args, _)) = val.as_call() {
        if let Some((inner, "unless")) = of.as_member() {
            return (inner.clone(), args.first().cloned());
        }
    }
    (val.clone(), None)
}

pub(super) fn is_harmless(val: &Val) -> bool {
    let Some((pkg, name)) = val.origin() else {
        return false;
    };
    if HARMLESS.contains(&pkg) {
        return true;
    }
    // @adonisjs/core/bodyparser_middleware
    if pkg.starts_with("@adonisjs/") {
        let own = pkg.splitn(3, '/').take(2).collect::<Vec<_>>().join("/");
        return HARMLESS.contains(&own.as_str())
            || ["initialize_auth", "silent_auth"]
                .iter()
                .any(|w| pkg.contains(w));
    }
    // Hono's own middleware; its logins are handled before.
    pkg.starts_with("hono/") && !sounds_like_login(&format!("{pkg} {name}"))
}
