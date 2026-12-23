//! What hooks, decorators and guards on the way to a handler ask for.

use std::rc::Rc;

use super::interp::{bound, Given, Kind, Py};
use super::types::{called, last};
use crate::ast::Nd;
use crate::langs::script::record::{both, string_schema, Record};
use crate::langs::script::value::{Class, Func, Http, Slot, Val};
use crate::model::{Auth, Scheme};

/// What is known on the way from the application to the handler.
#[derive(Default)]
pub(super) struct Way {
    pub auth: Option<Auth>,
    /// Logins that were looked at without turning anyone away.
    pub offered: Vec<Scheme>,
    /// The cookie that carries the session, when there is one.
    pub session: Option<String>,
    /// Everything the hooks read and answer.
    pub record: Record,
    /// The code followed now is the handler itself.
    pub at_handler: bool,
    /// The handler answers 401 to somebody.
    pub refused: bool,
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
            None => Auth::None,
        }
    }

    /// A user has to be there, however the application knows them.
    pub fn need_user(&mut self) {
        if !self.offered.is_empty() {
            let offered = std::mem::take(&mut self.offered);
            self.add(any(&offered, false));
        } else if matches!(self.auth, None | Some(Auth::None)) {
            match self.session.clone() {
                Some(cookie) => self.add(any(&[Scheme::Cookie(cookie)], false)),
                None => self.add(Auth::Unknown),
            }
        }
    }

    /// Take over what one piece of code showed.
    pub fn follow(&mut self, mut record: Record, name: &str, reads: bool) {
        let mut schemes = credentials(&record);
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
                self.need_user();
            } else if !self.offered.is_empty() && (!self.at_handler || self.refused) {
                // The credentials came from something before this.
                self.need_user();
            } else if sounds_like_login(name) && self.auth.is_none() {
                self.add(Auth::Unknown);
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

/// One of several logins is enough.
pub(super) fn alternatives(all: Vec<Auth>) -> Auth {
    let mut sets: Vec<Vec<Scheme>> = Vec::new();
    let mut open = false;
    for auth in all {
        match auth {
            Auth::Unknown => return Auth::Unknown,
            Auth::None => open = true,
            Auth::Schemes { any_of, optional } => {
                open |= optional;
                for set in any_of {
                    if !sets.contains(&set) {
                        sets.push(set);
                    }
                }
            }
        }
    }
    if sets.is_empty() {
        return Auth::None;
    }
    Auth::Schemes {
        any_of: sets,
        optional: open,
    }
}

/// The logins a piece of code looks at.
fn credentials(record: &Record) -> Vec<Scheme> {
    let mut out = record.schemes.clone();
    if !record.denies && !record.user_set {
        return out;
    }
    for read in &record.reads {
        let scheme = match read.slot {
            Slot::Header if read.name.eq_ignore_ascii_case("authorization") => {
                if out
                    .iter()
                    .any(|s| matches!(s, Scheme::Bearer | Scheme::Basic))
                {
                    continue;
                }
                Scheme::Header("Authorization".to_owned())
            }
            Slot::Header if is_credential(&read.name) => Scheme::Header(read.name.clone()),
            Slot::Cookie if is_credential(&read.name) => Scheme::Cookie(read.name.clone()),
            Slot::Query if is_credential(&read.name) => Scheme::Query(read.name.clone()),
            _ => continue,
        };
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
        "login",
        "logged_in",
        "loggedin",
        "guard",
        "permission",
        "role",
        "acl",
        "token",
        "oidc",
        "keycloak",
        "okta",
        "cognito",
        "protect",
        "verify",
        "apikey",
        "api_key",
        "admin",
        "restrict",
        "credential",
        "current_user",
        "require_user",
        "scope",
    ]
    .iter()
    .any(|w| low.contains(w))
        && ![
            "csrf",
            "author_",
            "tokenobtain",
            "tokenrefresh",
            "cors",
            "sensitive",
        ]
        .iter()
        .any(|w| low.contains(w))
}

/// Names of everything a function is written in, for closures.
fn full_name(func: &Func) -> String {
    let mut names = vec![func.name.clone()];
    let mut at: Option<Nd> = func.nd.parent();
    while let Some(nd) = at {
        if matches!(nd.kind(), "function_definition" | "class_definition") {
            names.push(nd.field_text("name"));
        }
        at = nd.parent();
    }
    names.reverse();
    names.join(".")
}

impl Py {
    /// The arguments a framework calls a hook with, told by their names.
    fn hook_given(&self, func: &Rc<Func>, extra: &Given) -> Given {
        let family = self.request_family();
        let mut out = extra.clone();
        let own = func.owner.is_some() && func.this.is_some();
        let mut params = self.params_of(&func.nd);
        if own && !params.is_empty() {
            params.remove(0);
        }
        let takes = !matches!(family, "flask" | "bottle");
        let mut request = false;
        let mut rest = false;
        for (i, param) in params.iter().enumerate() {
            if param.kind != Kind::Plain {
                rest |= param.kind == Kind::Star;
                continue;
            }
            if out.named.iter().any(|(n, _)| *n == param.name) || i < extra.args.len() {
                continue;
            }
            let val = match param.name.as_str() {
                "request" | "req" | "conn" | "connection" | "http_request" | "_request"
                | "scope" | "r" => {
                    request = true;
                    Val::http(Http::Request(family))
                }
                "resp" | "response" | "res" => Val::http(Http::Response(family)),
                // process_resource(req, resp, resource, params) of Falcon
                "resource" if family == "falcon" => {
                    match self.shared.borrow().get("local:%resource") {
                        Some(resource) => resource.clone(),
                        None => continue,
                    }
                }
                "params" if family == "falcon" => Val::http(Http::Params),
                "handler" | "call_next" | "next" | "get_response" | "app" | "next_handler"
                | "receive" | "send" => Val::http(Http::Next),
                "self" | "view" => match extra.name("%owner") {
                    Some(owner) => owner,
                    None => continue,
                },
                _ if i == 0 && param.ty.is_none() && takes && !request => {
                    request = true;
                    Val::http(Http::Request(family))
                }
                _ => continue,
            };
            out.named.push((param.name.clone(), val));
        }
        if rest && takes && !request {
            // def wrapper(*args, **kwargs): the request is the first one.
            if let Some(owner) = extra.name("%owner") {
                out.args.push(owner);
            }
            out.args.push(Val::http(Http::Request(family)));
        }
        out.named.retain(|(n, _)| n != "%owner");
        out
    }

    /// Answers a hook gives instead of going on.
    fn answered(&self, done: &Val) {
        match done {
            Val::Nothing | Val::Null | Val::Bool(_) | Val::Func(_) | Val::Class(_) => {}
            Val::OneOf(all) => {
                for one in all.iter() {
                    self.answered(one);
                }
            }
            _ if done.entry("%reply").is_some() || matches!(done, Val::List(_) | Val::Map(_)) => {
                self.reply_value(done, 200);
            }
            // return HTTPError(401) answers as raising it does.
            _ if done.as_call().is_some() && self.failure(done).is_some() => {
                self.reply_value(done, 200);
            }
            _ => {}
        }
    }

    /// Follow one piece of code that runs before the handler.
    pub fn pass(&self, val: &Val, reads: bool, way: &mut Way) {
        self.deeper((), || self.pass_in(val, reads, way))
    }

    fn pass_in(&self, val: &Val, reads: bool, way: &mut Way) {
        match val {
            Val::List(items) => {
                let items = items.borrow().clone();
                for one in &items {
                    self.pass(one, reads, way);
                }
            }
            Val::OneOf(all) => {
                // Only one of them runs; what both ask for is not certain.
                let mut some = false;
                for one in all.iter() {
                    let mut own = Way {
                        session: way.session.clone(),
                        offered: way.offered.clone(),
                        ..Way::default()
                    };
                    self.pass(one, reads, &mut own);
                    some |= !matches!(own.auth, None | Some(Auth::None));
                    way.record.absorb(own.record);
                }
                if some {
                    way.add(Auth::Unknown);
                }
            }
            Val::Func(func) => self.pass_func(func, &Given::default(), reads, way),
            Val::Class(class) => {
                let owner = self.stand_in(class);
                self.pass_object(class, &owner, reads, way);
            }
            Val::Inst(inst) => {
                let class = Rc::clone(&inst.class);
                self.pass_object(&class, val, reads, way);
            }
            Val::Map(_) => {
                if let Some(inner) = val.entry("%around") {
                    self.pass_global(&inner, way);
                } else if let Some(inner) = val.entry("%middleware") {
                    let given = val.entry("%given").map(|g| g.entries()).unwrap_or_default();
                    self.pass_middleware(&inner, given, way);
                } else if let Some(inner) = val.entry("%dependency") {
                    self.pass(&inner, reads, way);
                } else if let Some(Val::Func(func)) = val.entry("%values") {
                    // Gets the name of the route and the values of the path.
                    let given =
                        Given::of(vec![Val::shaped(string_schema()), Val::http(Http::Params)]);
                    let record = self.recorded(|| {
                        self.call_func(&func, given, None, None);
                    });
                    way.follow(record, &func.name, reads);
                }
            }
            Val::Sym(_) => self.pass_library(val, way),
            _ => {}
        }
    }

    pub fn pass_func(&self, func: &Rc<Func>, extra: &Given, reads: bool, way: &mut Way) {
        let name = full_name(func);
        let mut inner = None;
        self.shared.borrow_mut().remove("local:%nexted");
        let mut record = self.recorded(|| {
            let done = self.call_func(func, self.hook_given(func, extra), None, None);
            if let Val::Func(made) = &done {
                inner = Some(Rc::clone(made));
            } else {
                self.answered(&done);
            }
        });
        self.only_before(&mut record);
        way.follow(record, &name, reads);
        // A function that makes the hook.
        if let Some(made) = inner.filter(|m| m.nd.id() != func.nd.id()) {
            let record = self.recorded(|| {
                let done = self.call_func(&made, self.hook_given(&made, extra), None, None);
                self.answered(&done);
            });
            way.follow(record, &full_name(&made), reads);
        }
    }

    /// What a wrapper gets from the handler inside it.
    pub fn handled(&self, at: Option<&Nd>) -> Val {
        let sent = self.records.borrow().last().map_or(0, |r| r.replies.len());
        let mut shared = self.shared.borrow_mut();
        shared
            .entry("local:%nexted".to_owned())
            .or_insert_with(|| Val::Int(i64::try_from(sent).unwrap_or(0)));
        shared
            .get("local:%handled")
            .cloned()
            .unwrap_or_else(|| Val::opaque(at))
    }

    /// What a wrapper answers after the handler is made of the handler's
    /// result, which is not known yet; see through_wrappers().
    fn only_before(&self, record: &mut Record) {
        let Some(sent) = self
            .shared
            .borrow()
            .get("local:%nexted")
            .and_then(Val::as_int)
        else {
            return;
        };
        let mut at = 0;
        let before = record.replies.len();
        record.replies.retain(|r| {
            at += 1;
            at <= sent || r.status.is_some_and(|s| s >= 400)
        });
        if record.replies.len() != before {
            self.shared
                .borrow_mut()
                .insert("local:%remade".to_owned(), Val::Bool(true));
        }
    }

    /// The decorators around a handler may put its result into something else.
    pub fn through_wrappers(&self, val: &Val) -> Val {
        let wrappers = self.shared.borrow_mut().remove("local:%wrappers");
        let mut val = val.clone();
        for wrapper in wrappers.map(|w| w.items()).unwrap_or_default().iter().rev() {
            let Val::Func(func) = wrapper else {
                continue;
            };
            self.shared.borrow_mut().remove("local:%nexted");
            self.shared
                .borrow_mut()
                .insert("local:%handled".to_owned(), val.clone());
            let mut out = Val::Nothing;
            self.sub_record(|| {
                out = self.call_func(func, self.hook_given(func, &Given::default()), None, None)
            });
            self.shared.borrow_mut().remove("local:%handled");
            if !out.is_nothing()
                && !out.is_opaque()
                && self.shared.borrow().contains_key("local:%nexted")
            {
                val = out;
            }
        }
        val
    }

    /// A hook that runs for every request may tell routes apart by their path.
    pub fn pass_global(&self, val: &Val, way: &mut Way) {
        let mut own = Way {
            session: way.session.clone(),
            offered: way.offered.clone(),
            ..Way::default()
        };
        let before = own.offered.len();
        self.pass(val, false, &mut own);
        let code = match val {
            Val::Func(func) => func.nd.text().to_owned(),
            Val::Class(class) => class.nd.text().to_owned(),
            Val::Inst(inst) => inst.class.nd.text().to_owned(),
            _ => String::new(),
        };
        let by_path = [
            ".path",
            ".endpoint",
            "path_info",
            "url_rule",
            ".url",
            "uri_template",
            "resolver_match",
            ".blueprint",
            "get_full_path",
        ]
        .iter()
        .any(|w| code.contains(w));
        match own.auth {
            Some(auth @ (Auth::Schemes { .. } | Auth::Unknown)) => {
                if by_path {
                    way.add(Auth::Unknown);
                    way.record
                        .remark("A hook decides by the path who may call this.");
                    own.record.replies.clear();
                } else {
                    way.add(auth);
                }
            }
            _ => {
                if own.offered.len() > before {
                    way.offer(&own.offered);
                }
            }
        }
        way.record.absorb(own.record);
    }

    /// Middleware given as a class with its arguments.
    fn pass_middleware(&self, what: &Val, given: Vec<(String, Val)>, way: &mut Way) {
        match what {
            Val::Class(class) => {
                let owner = self.apart(|| {
                    let mut named = given;
                    named.push(("app".to_owned(), Val::http(Http::Next)));
                    let args = vec![];
                    self.instance(class, Given { args, named }, None)
                });
                self.pass_global(&owner, way);
            }
            // def middleware(get_response): ... return middleware
            Val::Func(func) if self.request_family() == "django" => {
                let made = self.apart(|| {
                    self.call_func(func, Given::of(vec![Val::http(Http::Next)]), None, None)
                });
                match made {
                    Val::Func(_) => self.pass_global(&made, way),
                    _ => self.pass_global(what, way),
                }
            }
            Val::Func(_) | Val::Inst(_) => self.pass_global(what, way),
            Val::Sym(_) => {
                let made = Val::call(what.clone(), Vec::new(), given, None);
                self.pass_library(&made, way);
            }
            _ => {}
        }
    }

    /// An object whose method runs before the handler.
    fn pass_object(&self, class: &Rc<Class>, owner: &Val, reads: bool, way: &mut Way) {
        self.deeper((), || self.pass_object_in(class, owner, reads, way))
    }

    fn pass_object_in(&self, class: &Rc<Class>, owner: &Val, reads: bool, way: &mut Way) {
        let mut found = false;
        for name in [
            "dispatch",
            "process_request",
            "process_view",
            "process_resource",
            "authenticate_request",
            "__call__",
            "before_request",
            "handle",
        ] {
            let Some(func) = class.find_method(name) else {
                continue;
            };
            let func = match bound(&func, owner) {
                Val::Func(func) => func,
                _ => continue,
            };
            let raw = self
                .params_of(&func.nd)
                .iter()
                .any(|p| p.name == "scope" || p.name == "environ");
            if raw {
                // Written against ASGI or WSGI itself.
                if sounds_like_login(&class.name) {
                    way.add(Auth::Unknown);
                }
                return;
            }
            found = true;
            let record = self.recorded(|| {
                let done =
                    self.call_func(&func, self.hook_given(&func, &Given::default()), None, None);
                self.answered(&done);
            });
            way.follow(record, &class.name, reads);
            if name == "dispatch" || name == "__call__" {
                break;
            }
        }
        if !found {
            if let Some((pkg, name)) = class.outside_bases().first() {
                let made = Val::call(
                    Val::ext(pkg, &[name.as_str()]),
                    Vec::new(),
                    owner_args(owner),
                    None,
                );
                self.pass_library(&made, way);
                return;
            }
            if sounds_like_login(&class.name) {
                way.add(Auth::Unknown);
            }
        }
    }

    /// Decorators below the one that registered the function, outermost first.
    pub fn pass_decorators(&self, func: &Rc<Func>, owner: Option<&Val>, way: &mut Way) {
        for (dec, _) in &func.decorators {
            self.pass_decorator(dec, owner, way);
        }
    }

    pub fn pass_decorator(&self, dec: &Val, owner: Option<&Val>, way: &mut Way) {
        self.deeper((), || self.pass_decorator_in(dec, owner, way))
    }

    fn pass_decorator_in(&self, dec: &Val, owner: Option<&Val>, way: &mut Way) {
        match dec {
            Val::Func(func) => {
                // Put it on the handler, which is not entered here.
                let made = self.apart(|| {
                    self.call_func(func, Given::of(vec![Val::http(Http::Next)]), None, None)
                });
                let mut extra = Given::default();
                if let Some(owner) = owner {
                    extra.named.push(("%owner".to_owned(), owner.clone()));
                }
                match made {
                    Val::Func(inner) if inner.nd.id() != func.nd.id() => {
                        // What another decorator put on the wrapper does.
                        for (other, _) in &inner.decorators {
                            if called(other).is_none_or(|(_, n)| n != "wraps") {
                                self.pass_decorator(other, owner, way);
                            }
                        }
                        self.shared.borrow_mut().remove("local:%remade");
                        self.pass_func(&inner, &extra, true, way);
                        let mut shared = self.shared.borrow_mut();
                        if shared.remove("local:%remade").is_some() {
                            let list = shared
                                .entry("local:%wrappers".to_owned())
                                .or_insert_with(|| Val::list(Vec::new()));
                            if let Val::List(items) = list {
                                items.borrow_mut().push(Val::Func(inner));
                            }
                        }
                    }
                    // A library made the wrapper.
                    made @ Val::Sym(_) if made.as_call().is_some() => self.pass_library(&made, way),
                    _ if sounds_like_login(&full_name(func)) => way.add(Auth::Unknown),
                    _ => {}
                }
            }
            Val::Inst(inst) => {
                if let Some(func) = inst.class.find_method("__call__") {
                    let bound = bound(&func, dec);
                    self.pass_decorator(&bound, owner, way);
                }
            }
            Val::Class(class) if sounds_like_login(&class.name) => way.add(Auth::Unknown),
            Val::OneOf(all) => {
                for one in all.iter() {
                    self.pass_decorator(one, owner, way);
                }
            }
            Val::Sym(_) => self.pass_library(dec, way),
            _ => {}
        }
    }

    // ----- Libraries -----

    pub fn pass_library(&self, val: &Val, way: &mut Way) {
        if let Some((of, args, _)) = val.as_call() {
            let word = last(&of.ext_name().map(|(_, n)| n).unwrap_or_default()).to_owned();
            // Middleware(Class, option=...), DefineMiddleware(Class, ...)
            if matches!(word.as_str(), "Middleware" | "DefineMiddleware") {
                if let (Some(first), Some((_, _, named))) = (args.first(), val.as_call()) {
                    self.pass_middleware(first, named.to_vec(), way);
                }
                return;
            }
            // method_decorator(login_required, name='dispatch'), falcon.before(hook)
            if matches!(word.as_str(), "method_decorator" | "decorator") {
                for one in args.iter().flat_map(|a| a.items()) {
                    self.pass_decorator(&one, None, way);
                }
                return;
            }
            if word == "before" {
                if let Some(Val::Func(func)) = args.first() {
                    let mut extra = Given::default();
                    let rest = args.iter().skip(1);
                    // The hook's own arguments come after the first four.
                    let names = self.params_of(&func.nd);
                    for (param, arg) in names.iter().skip(4).zip(rest) {
                        extra.named.push((param.name.clone(), arg.clone()));
                    }
                    self.pass_func(func, &extra, true, way);
                } else if let Some(first) = args.first() {
                    self.pass(first, true, way);
                }
                return;
            }
        }
        if let Some(auth) = self.library_login(val, way) {
            if !matches!(auth, Auth::None) {
                way.add(auth);
            }
            return;
        }
        if sounds_like_login(&val.words()) {
            way.add(Auth::Unknown);
        }
    }

    /// The name of the cookie that carries the session.
    pub fn session_cookie(&self, framework: &str) -> Option<String> {
        Some(match framework {
            "django" | "drf" | "django-ninja" => self
                .django_setting("SESSION_COOKIE_NAME")
                .and_then(|n| n.as_str())
                .unwrap_or_else(|| "sessionid".to_owned()),
            f if f.starts_with("flask") || f == "apiflask" => self
                .flask_setting("SESSION_COOKIE_NAME")
                .and_then(|n| n.as_str())
                .unwrap_or_else(|| "session".to_owned()),
            _ => return None,
        })
    }

    /// A value of app.config, wherever it was set.
    pub fn flask_setting(&self, name: &str) -> Option<Val> {
        let routers = self.routers.borrow();
        for router in routers.iter().filter(|r| r.is_app) {
            if let Some(val) = router.prop("config").and_then(|c| c.entry(name)) {
                return Some(val);
            }
        }
        drop(routers);
        // from_object(Config): a class that holds it
        let classes = self.classes.borrow();
        classes
            .iter()
            .filter(|c| c.name.to_lowercase().contains("config"))
            .find_map(|c| c.find_fixed(name))
    }

    /// The login a library's hook or decorator stands for. None when the
    /// library has nothing to do with logins.
    fn library_login(&self, val: &Val, way: &mut Way) -> Option<Auth> {
        let given = match val.as_call() {
            Some((_, args, named)) => Given {
                args: args.to_vec(),
                named: named.to_vec(),
            },
            None => Given::default(),
        };
        let of = val.as_call().map_or(val, |(of, _, _)| of);
        // auth.login_required of an object made by a library
        if let Some((owner, method)) = of.as_member() {
            if let Some(auth) = self.member_login(owner, method, &given, way) {
                return Some(auth);
            }
        }
        let (pkg, name) = of
            .ext_name()
            .map(|(p, n)| (p.to_owned(), n))
            .or_else(|| of.origin().map(|(p, n)| (p.to_owned(), n)))?;
        let word = of
            .as_member()
            .map_or_else(|| last(&name).to_owned(), |(_, n)| n.to_owned());
        let bearer = || any(&[Scheme::Bearer], false);
        let session = |py: &Self, way: &Way, framework: &str| {
            let cookie = way.session.clone().or_else(|| py.session_cookie(framework));
            cookie.map_or(Auth::Unknown, |c| any(&[Scheme::Cookie(c)], false))
        };
        Some(match (pkg.as_str(), word.as_str()) {
            (
                "functools" | "contextlib" | "typing" | "builtins" | "abc" | "asyncio"
                | "contextmanager",
                _,
            ) => return None,
            ("flask_login", "login_required" | "fresh_login_required") => {
                session(self, way, "flask")
            }
            ("flask_jwt_extended", _)
                if word.contains("required") || word == "verify_jwt_in_request" =>
            {
                let schemes = self.jwt_places(&given);
                if given.flag("optional") == Some(true) || word.contains("optional") {
                    way.offer(&schemes);
                    return Some(Auth::None);
                }
                any(&schemes, false)
            }
            ("flask_jwt", "jwt_required") => {
                any(&[Scheme::Header("Authorization".to_owned())], false)
            }
            ("flask_praetorian", "auth_required" | "roles_required" | "roles_accepted") => bearer(),
            (
                "flask_security",
                "auth_required"
                | "auth_token_required"
                | "http_auth_required"
                | "login_required"
                | "roles_required"
                | "roles_accepted"
                | "permissions_required",
            ) => {
                let mut schemes = Vec::new();
                for kind in given.args.iter().filter_map(Val::as_str) {
                    schemes.push(match kind.as_str() {
                        "token" => Scheme::Header("Authentication-Token".to_owned()),
                        "basic" => Scheme::Basic,
                        _ => Scheme::Cookie(self.session_cookie("flask").unwrap_or_default()),
                    });
                }
                match word.as_str() {
                    "auth_token_required" => {
                        schemes = vec![Scheme::Header("Authentication-Token".to_owned())]
                    }
                    "http_auth_required" => schemes = vec![Scheme::Basic],
                    "auth_required" if !schemes.is_empty() => {}
                    _ => return Some(session(self, way, "flask")),
                }
                any(&schemes, false)
            }
            ("authlib", "ResourceProtector" | "BearerTokenValidator") => bearer(),
            (
                "django",
                "login_required"
                | "permission_required"
                | "user_passes_test"
                | "staff_member_required"
                | "superuser_required"
                | "LoginRequiredMixin"
                | "PermissionRequiredMixin"
                | "UserPassesTestMixin"
                | "AccessMixin"
                | "login_not_required",
            ) => {
                if word == "login_not_required" {
                    return Some(Auth::None);
                }
                session(self, way, "django")
            }
            ("django" | "corsheaders" | "whitenoise" | "debug_toolbar", _) => Auth::None,
            (
                "rest_framework",
                "permission_classes"
                | "authentication_classes"
                | "api_view"
                | "action"
                | "throttle_classes"
                | "renderer_classes"
                | "parser_classes"
                | "schema",
            ) => Auth::None,
            ("starlette" | "fastapi", "requires") => {
                way.need_user();
                let status = given
                    .name("status_code")
                    .and_then(|s| s.as_int())
                    .unwrap_or(403);
                if given.name("redirect").is_some() {
                    way.record.reply(Some(303), None, None);
                } else {
                    let (mime, body) = super::replies::error_body("starlette", None);
                    way.record.reply(Some(status), mime, body);
                }
                Auth::None
            }
            ("starlette" | "fastapi", "AuthenticationMiddleware") => {
                let backend = given
                    .name("backend")
                    .or_else(|| given.args.first().cloned());
                if let Some(backend) = backend {
                    self.starlette_backend(&backend, way);
                }
                Auth::None
            }
            ("starlette" | "fastapi", "SessionMiddleware") => {
                let cookie = given.name("session_cookie").and_then(|c| c.as_str());
                way.session = Some(cookie.unwrap_or_else(|| "session".to_owned()));
                Auth::None
            }
            (
                "starlette" | "fastapi" | "flask" | "sanic" | "falcon" | "bottle" | "aiohttp"
                | "tornado",
                _,
            ) if !sounds_like_login(&word) => Auth::None,
            ("tornado", "authenticated") => {
                self.tornado_login(way);
                Auth::None
            }
            ("bottle", "auth_basic") => {
                way.record.reply(
                    Some(401),
                    Some("text/html".to_owned()),
                    Some(string_schema()),
                );
                any(&[Scheme::Basic], false)
            }
            (
                "aiohttp_security",
                "login_required" | "has_permission" | "check_authorized" | "check_permission",
            ) => {
                way.need_user();
                Auth::None
            }
            ("aiohttp_jwt", "JWTMiddleware") => {
                if given.flag("credentials_required") == Some(false) {
                    way.offer(&[Scheme::Bearer]);
                    return Some(Auth::None);
                }
                bearer()
            }
            ("aiohttp_jwt", _) => bearer(),
            ("aiohttp_basicauth", "BasicAuthMiddleware") => {
                if given.flag("force") == Some(false) {
                    return Some(Auth::None);
                }
                any(&[Scheme::Basic], false)
            }
            ("sanic_jwt" | "sanic_jwt_extended", "protected" | "scoped" | "jwt_required") => {
                bearer()
            }
            ("falcon_auth" | "falcon_auth2", "FalconAuthMiddleware" | "AuthMiddleware") => {
                let backend = given.args.first().cloned().unwrap_or(Val::Nothing);
                self.falcon_backend(&backend)
            }
            ("litestar" | "starlite", _) => return None,
            (
                "requests" | "httpx" | "celery" | "pytest" | "drf_spectacular" | "drf_yasg"
                | "ratelimit" | "flask_limiter" | "slowapi" | "flask_cors" | "flask_caching"
                | "cachetools" | "tenacity" | "prometheus_client" | "sentry_sdk" | "structlog"
                | "logging" | "loguru" | "flasgger" | "apispec" | "opentelemetry" | "pydantic"
                | "sqlalchemy" | "aiocache" | "marshmallow" | "webargs" | "flask_smorest"
                | "flask_restful" | "flask_restx" | "sanic_ext" | "sanic_openapi" | "%operator",
                _,
            ) => Auth::None,
            _ => return None,
        })
    }

    /// Methods of objects such as HTTPBasicAuth() of flask_httpauth.
    fn member_login(
        &self,
        owner: &Val,
        method: &str,
        given: &Given,
        way: &mut Way,
    ) -> Option<Auth> {
        if let Val::Router(_) = owner {
            return Some(Auth::None);
        }
        let (pkg, word) = called(owner)?;
        if !matches!(
            method,
            "login_required"
                | "auth_required"
                | "protected"
                | "required"
                | "require"
                | "__call__"
                | "authenticated"
                | "token_required"
                | "accept_token"
                | "require_login"
                | "protect"
        ) {
            return None;
        }
        let auth = self.object_login(&pkg, &word, owner)?;
        let open = given
            .name("optional")
            .is_some_and(|o| !matches!(o, Val::Bool(false) | Val::Null));
        if open {
            if let Auth::Schemes { any_of, .. } = &auth {
                let all: Vec<Scheme> = any_of.iter().flatten().cloned().collect();
                way.offer(&all);
            }
            return Some(Auth::None);
        }
        Some(auth)
    }

    /// The login an object of an extension checks.
    pub fn object_login(&self, pkg: &str, word: &str, made: &Val) -> Option<Auth> {
        let (_, args, named) = made.as_call()?;
        let given = Given {
            args: args.to_vec(),
            named: named.to_vec(),
        };
        Some(match (pkg, word) {
            ("flask_httpauth" | "apiflask" | "sanic_httpauth" | "quart_httpauth", _) => {
                match word {
                    "HTTPBasicAuth" => any(&[Scheme::Basic], false),
                    "HTTPTokenAuth" | "HTTPAPIKeyAuth" => {
                        let header = given.name("header").and_then(|h| h.as_str());
                        let scheme = given
                            .text(0, "scheme")
                            .unwrap_or_else(|| "Bearer".to_owned());
                        any(
                            &[match header {
                                Some(header) => Scheme::Header(header),
                                None if word == "HTTPAPIKeyAuth" => Scheme::Header(
                                    given
                                        .name("param_name")
                                        .and_then(|n| n.as_str())
                                        .unwrap_or_else(|| "X-API-Key".to_owned()),
                                ),
                                None if scheme.eq_ignore_ascii_case("bearer") => Scheme::Bearer,
                                None => Scheme::Header("Authorization".to_owned()),
                            }],
                            false,
                        )
                    }
                    "HTTPDigestAuth" => any(&[Scheme::Header("Authorization".to_owned())], false),
                    "MultiAuth" | "HTTPMultiAuth" => alternatives(
                        given
                            .args
                            .iter()
                            .map(|a| {
                                called(a)
                                    .and_then(|(p, w)| self.object_login(&p, &w, a))
                                    .unwrap_or(Auth::Unknown)
                            })
                            .collect(),
                    ),
                    _ => return None,
                }
            }
            ("authlib", "ResourceProtector") => any(&[Scheme::Bearer], false),
            ("flask_oidc", "OpenIDConnect") => Auth::Unknown,
            ("sanic_token_auth", "SanicTokenAuth") => {
                let header = given.name("header").and_then(|h| h.as_str());
                any(&[header.map_or(Scheme::Bearer, Scheme::Header)], false)
            }
            ("fastapi_login", "LoginManager") => {
                let cookie = given.flag("use_cookie") == Some(true);
                let mut schemes = vec![Scheme::Bearer];
                if cookie {
                    schemes.push(Scheme::Cookie("access-token".to_owned()));
                }
                any(&schemes, false)
            }
            _ => return None,
        })
    }

    /// Where flask_jwt_extended looks for the token.
    fn jwt_places(&self, given: &Given) -> Vec<Scheme> {
        let places = given
            .name("locations")
            .or_else(|| self.flask_setting("JWT_TOKEN_LOCATION"))
            .map(|l| l.items())
            .unwrap_or_default();
        let setting = |name: &str, default: &str| {
            self.flask_setting(name)
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| default.to_owned())
        };
        let refresh = given.flag("refresh") == Some(true);
        let mut out = Vec::new();
        for place in places.iter().filter_map(Val::as_str) {
            out.push(match place.as_str() {
                "cookies" if refresh => {
                    Scheme::Cookie(setting("JWT_REFRESH_COOKIE_NAME", "refresh_token_cookie"))
                }
                "cookies" => {
                    Scheme::Cookie(setting("JWT_ACCESS_COOKIE_NAME", "access_token_cookie"))
                }
                "query_string" => Scheme::Query(setting("JWT_QUERY_STRING_NAME", "jwt")),
                "headers" => jwt_header(&setting("JWT_HEADER_NAME", "Authorization")),
                _ => continue,
            });
        }
        if out.is_empty() {
            out.push(jwt_header(&setting("JWT_HEADER_NAME", "Authorization")));
        }
        out
    }

    /// authenticate(conn) of a backend for Starlette's middleware.
    fn starlette_backend(&self, backend: &Val, way: &mut Way) {
        let Some(class) = self.class_of(backend) else {
            return;
        };
        let Some(func) = class.find_method("authenticate") else {
            return;
        };
        let owner = match backend {
            Val::Inst(_) => backend.clone(),
            _ => self.stand_in(&class),
        };
        let mut record = self.recorded(|| {
            let what = Val::http(Http::Request("starlette"));
            self.call_func(&func, Given::of(vec![what]), Some(owner), None);
        });
        record.denies = false;
        record.user_set = true;
        way.follow(record, &class.name, false);
    }

    fn falcon_backend(&self, backend: &Val) -> Auth {
        self.deeper(Auth::Unknown, || self.falcon_backend_in(backend))
    }

    fn falcon_backend_in(&self, backend: &Val) -> Auth {
        let Some((_, word)) = called(backend) else {
            return Auth::Unknown;
        };
        let given = backend.as_call().map(|(_, args, named)| Given {
            args: args.to_vec(),
            named: named.to_vec(),
        });
        let prefix = given
            .as_ref()
            .and_then(|g| {
                g.name("auth_header_prefix")
                    .or_else(|| g.name("auth_header_type"))
            })
            .and_then(|p| p.as_str());
        match word.as_str() {
            "BasicAuthBackend" => any(&[Scheme::Basic], false),
            "JWTAuthBackend" => match prefix.as_deref() {
                Some(p) if p.eq_ignore_ascii_case("bearer") => any(&[Scheme::Bearer], false),
                _ => any(&[Scheme::Header("Authorization".to_owned())], false),
            },
            "TokenAuthBackend" => any(&[Scheme::Header("Authorization".to_owned())], false),
            "NoneAuthBackend" => Auth::None,
            "MultiAuthBackend" => {
                let all = given
                    .map(|g| g.args.iter().flat_map(|a| a.items()).collect::<Vec<_>>())
                    .unwrap_or_default();
                alternatives(all.iter().map(|b| self.falcon_backend(b)).collect())
            }
            _ => Auth::Unknown,
        }
    }

    // ----- REST framework -----

    /// The login the permissions and authentications of a view ask for.
    pub fn drf_login(
        &self,
        owner: &Val,
        class: Option<&Rc<Class>>,
        func: Option<&Rc<Func>>,
        method: &str,
        way: &mut Way,
    ) {
        let marked = |name: &str| -> Option<Val> {
            func?.decorators.iter().find_map(|(d, _)| {
                let (_, word) = called(d)?;
                (word == name).then(|| d.as_call()?.1.first().cloned())?
            })
        };
        let setting = |name: &str| -> Option<Val> {
            marked(name).or_else(|| match class {
                Some(class) => {
                    let method = if name == "permission_classes" {
                        "get_permissions"
                    } else {
                        "get_authenticators"
                    };
                    if class.find_method(method).is_some() {
                        let mut found = Val::Nothing;
                        self.recorded(|| {
                            found = self.call_method(owner, method, Given::default(), None)
                        });
                        return Some(found);
                    }
                    self.view_setting(owner, class, name)
                }
                None => {
                    let key = if name == "permission_classes" {
                        "DEFAULT_PERMISSION_CLASSES"
                    } else {
                        "DEFAULT_AUTHENTICATION_CLASSES"
                    };
                    let list = self.django_setting("REST_FRAMEWORK")?.entry(key)?;
                    Some(Val::list(
                        list.items()
                            .iter()
                            .map(|v| match v {
                                Val::Str(text) => self
                                    .dotted(text)
                                    .unwrap_or_else(|| super::interp::library(text)),
                                other => other.clone(),
                            })
                            .collect(),
                    ))
                }
            })
        };
        let permissions = match setting("permission_classes") {
            Some(Val::OneOf(all)) => {
                // Chosen by something that is not known.
                let some: Vec<bool> = all
                    .iter()
                    .map(|one| {
                        one.items()
                            .iter()
                            .any(|p| self.asks(p, owner, method, way) != Some(false))
                    })
                    .collect();
                if some.iter().any(|s| *s) && !some.iter().all(|s| *s) {
                    way.add(Auth::Unknown);
                    return;
                }
                all.first().map(|v| v.items()).unwrap_or_default()
            }
            Some(val) => val.items(),
            None => Vec::new(),
        };
        let mut needed = false;
        for one in &permissions {
            match self.asks(one, owner, method, way) {
                Some(true) => needed = true,
                Some(false) => {}
                None => {
                    way.add(Auth::Unknown);
                    return;
                }
            }
        }
        if !needed {
            return;
        }
        let kinds = match setting("authentication_classes") {
            Some(val) => val.items(),
            None => vec![
                Val::ext(
                    "rest_framework",
                    &["authentication", "SessionAuthentication"],
                ),
                Val::ext("rest_framework", &["authentication", "BasicAuthentication"]),
            ],
        };
        let all: Vec<Auth> = kinds.iter().map(|k| self.drf_scheme(k)).collect();
        if all.is_empty() {
            way.add(Auth::Unknown);
            return;
        }
        way.add(alternatives(all));
        let (mime, body) = super::replies::error_body("drf", None);
        way.record.reply(Some(401), mime, body);
    }

    /// Whether a permission needs a login. None when that is not known.
    fn asks(&self, val: &Val, owner: &Val, method: &str, way: &mut Way) -> Option<bool> {
        let safe = matches!(method, "GET" | "HEAD" | "OPTIONS");
        if let Some((of, args, _)) = val.as_call() {
            let name = of.ext_name();
            if let Some(("%operator", op)) = name.as_ref().map(|(p, n)| (*p, n.clone())) {
                let mut found: Vec<Option<bool>> = Vec::new();
                for arg in args {
                    found.push(self.asks(arg, owner, method, way));
                }
                return match op.as_str() {
                    "&" => {
                        if found.contains(&Some(true)) {
                            Some(true)
                        } else if found.contains(&None) {
                            None
                        } else {
                            Some(false)
                        }
                    }
                    "|" => {
                        if found.contains(&Some(false)) {
                            Some(false)
                        } else if found.contains(&None) {
                            None
                        } else {
                            Some(true)
                        }
                    }
                    _ => None,
                };
            }
        }
        if let Some(class) = self.class_of(val) {
            if let Some(func) = class.find_method("has_permission") {
                let this = match val {
                    Val::Inst(_) => val.clone(),
                    _ => self.stand_in(&class),
                };
                let mut done = Val::Nothing;
                let record = self.recorded(|| {
                    let args = vec![Val::http(Http::Request("drf")), owner.clone()];
                    done = self.call_func(&func, Given::of(args), Some(this), None);
                });
                if matches!(done, Val::Bool(true)) {
                    return Some(false);
                }
                if !record.schemes.is_empty() || record.reads.iter().any(|r| is_credential(&r.name))
                {
                    let mut record = record;
                    record.denies = true;
                    way.follow(record, &class.name, true);
                    return Some(false);
                }
                return Some(record.session);
            }
            return match class.outside_bases().first() {
                Some((_, name)) => library_permission(last(name), safe),
                None => Some(false),
            };
        }
        let name = val
            .ext_name()
            .map(|(_, n)| n)
            .or_else(|| val.as_call()?.0.ext_name().map(|(_, n)| n))?;
        library_permission(last(&name), safe)
    }

    fn drf_scheme(&self, val: &Val) -> Auth {
        let header = || any(&[Scheme::Header("Authorization".to_owned())], false);
        let class = self.class_of(val);
        if let Some(class) = &class {
            if let Some(func) = class.find_method("authenticate") {
                let mut record = self.recorded(|| {
                    let what = Val::http(Http::Request("drf"));
                    self.call_func(
                        &func,
                        Given::of(vec![what]),
                        Some(self.stand_in(class)),
                        None,
                    );
                });
                record.denies = true;
                let schemes = credentials(&record);
                return if schemes.is_empty() {
                    Auth::Unknown
                } else {
                    any(&schemes, false)
                };
            }
            if let Some(word) = class.find_fixed("keyword").and_then(|k| k.as_str()) {
                return if word.eq_ignore_ascii_case("bearer") {
                    any(&[Scheme::Bearer], false)
                } else {
                    header()
                };
            }
        }
        let name = match &class {
            Some(class) => class.outside_bases().first().map(|(_, n)| n.clone()),
            None => val.ext_name().map(|(_, n)| n),
        };
        match name.as_deref().map(last) {
            Some("SessionAuthentication") => any(
                &[Scheme::Cookie(
                    self.session_cookie("drf").unwrap_or_default(),
                )],
                false,
            ),
            Some("BasicAuthentication") => any(&[Scheme::Basic], false),
            Some("TokenAuthentication") => header(),
            Some(
                "JWTAuthentication"
                | "JWTStatelessUserAuthentication"
                | "JWTTokenUserAuthentication"
                | "OAuth2Authentication"
                | "OAuth2AuthenticationMixin",
            ) => any(&[Scheme::Bearer], false),
            _ => Auth::Unknown,
        }
    }

    // ----- Classes of views -----

    /// Decorators and mixins on a view class that apply to a method of it.
    pub fn pass_class(
        &self,
        class: &Rc<Class>,
        owner: &Val,
        method: &str,
        func: Option<&Rc<Func>>,
        way: &mut Way,
    ) {
        let low = method.to_lowercase();
        for near in class.line_up() {
            for (dec, _) in &near.decorators {
                // method_decorator(x, name='get') is for one method only.
                let name = super::types::named(dec, "name").and_then(|n| n.as_str());
                if name.is_some_and(|n| n != "dispatch" && n != low) {
                    continue;
                }
                // A hook of Falcon on a class wraps the methods it has then,
                // not those a class below adds.
                let later = func
                    .and_then(|f| f.owner.as_ref())
                    .is_some_and(|own| !near.line_up().iter().any(|class| Rc::ptr_eq(class, own)));
                if later && called(dec).is_some_and(|(pkg, _)| pkg == "falcon") {
                    continue;
                }
                self.pass_decorator(dec, Some(owner), way);
            }
        }
        for key in ["decorators", "method_decorators"] {
            let Some(val) = class.find_fixed(key) else {
                continue;
            };
            let list = match &val {
                Val::Map(_) => val.entry(&low).map(|l| l.items()).unwrap_or_default(),
                _ => val.items(),
            };
            for dec in list {
                self.pass_decorator(&dec, Some(owner), way);
            }
        }
        for (pkg, name) in class.outside_bases() {
            if matches!(
                last(&name),
                "LoginRequiredMixin" | "PermissionRequiredMixin" | "UserPassesTestMixin"
            ) {
                self.pass_library(&Val::ext(&pkg, &[last(&name)]), way);
            }
        }
        // Code of the class that runs before every method.
        for name in ["prepare", "dispatch", "initial", "dispatch_request"] {
            let Some(before) = class.find_method(name) else {
                continue;
            };
            // Without methods for the verbs it is the handler itself.
            if name == "dispatch_request" && self.verbs_of(class).is_empty() {
                continue;
            }
            let Val::Func(before) = bound(&before, owner) else {
                continue;
            };
            self.pass_func(&before, &Given::default(), true, way);
        }
        if let Some(func) = func {
            self.pass_decorators(func, Some(owner), way);
        }
    }
}

fn jwt_header(name: &str) -> Scheme {
    if name.eq_ignore_ascii_case("authorization") {
        Scheme::Bearer
    } else {
        Scheme::Header(name.to_owned())
    }
}

fn owner_args(owner: &Val) -> Vec<(String, Val)> {
    match owner {
        Val::Inst(inst) => inst.props.borrow().clone(),
        _ => Vec::new(),
    }
}

fn library_permission(name: &str, safe: bool) -> Option<bool> {
    Some(match name {
        "AllowAny" | "BasePermission" | "BasePermissionMetaclass" => false,
        "IsAuthenticated"
        | "IsAdminUser"
        | "DjangoModelPermissions"
        | "DjangoObjectPermissions"
        | "TokenHasScope"
        | "TokenHasReadWriteScope"
        | "TokenHasResourceScope"
        | "IsAuthenticatedOrTokenHasScope" => true,
        "IsAuthenticatedOrReadOnly" | "DjangoModelPermissionsOrAnonReadOnly" => !safe,
        _ => return None,
    })
}
