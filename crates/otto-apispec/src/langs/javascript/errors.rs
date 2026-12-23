//! What an application makes of an error: its own error handlers, and the parts
//! of the error objects they look at.

use std::rc::Rc;

use serde_json::json;

use super::handler::reply_map;
use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::graph::Router;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Http, Scope, Val};
use crate::model::Reply;

/// On an object that new made with a constructor function.
pub(super) const MADE: &str = "%made";
/// Set while an error handler of the application is followed.
const BUSY: &str = "local:%erring";
/// The error handler gave the error on.
const PASSED: &str = "local:%passed";
/// How often the caller was sent to the page to log in on.
const TURNED: &str = "local:%turned";

/// A try block that is being followed.
#[derive(Default)]
pub(super) struct Trying {
    pub thrown: Vec<Val>,
    /// The rest of the middleware runs inside it.
    pub goes_on: bool,
}

impl Js {
    /// The application answers errors, or paths it does not know, by itself.
    pub(super) fn own_errors(&self, kind: &str, family: &str, of: &Rc<Router>, run: Option<&Val>) {
        let entry = Val::map(vec![
            ("of".to_owned(), Val::Router(Rc::clone(of))),
            ("run".to_owned(), run.cloned().unwrap_or(Val::Nothing)),
        ]);
        let mut shared = self.shared.borrow_mut();
        let list = shared
            .entry(format!("{kind}:{family}"))
            .or_insert_with(|| Val::list(Vec::new()));
        if let Val::List(list) = list {
            list.borrow_mut().push(entry);
        }
    }

    /// Whether there is code of the application for what goes wrong here.
    fn handlers_for(&self, kind: &str, family: &str) -> Vec<Val> {
        let shared = self.shared.borrow();
        let Some(all) = shared.get(&format!("{kind}:{family}")).map(Val::items) else {
            return Vec::new();
        };
        let chain: Vec<Rc<Router>> = shared
            .get("local:%chain")
            .map(|c| c.items().iter().filter_map(Val::as_router).collect())
            .unwrap_or_default();
        let run = |entry: &Val| entry.entry("run").unwrap_or(Val::Nothing);
        if chain.is_empty() {
            return all.iter().map(run).collect();
        }
        // The router next to the route is asked first; only the application
        // itself knows what is missing.
        let asked: Vec<&Rc<Router>> = if kind == "missing" {
            chain.iter().take(1).collect()
        } else {
            chain.iter().rev().collect()
        };
        let mut out = Vec::new();
        for router in asked {
            for entry in &all {
                let of = entry.entry("of").and_then(|o| o.as_router());
                if of.is_some_and(|o| Rc::ptr_eq(&o, router)) {
                    out.push(run(entry));
                }
            }
        }
        out
    }

    /// Answers the application's own code gives for an error. None without
    /// such code, and nothing in the list when it could not be followed.
    pub(super) fn own_answer(
        &self,
        kind: &str,
        family: &str,
        status: i64,
        err: Option<&Val>,
    ) -> Option<Vec<Reply>> {
        if self.shared.borrow().contains_key(BUSY) {
            return None;
        }
        let caught = if kind == "errors" {
            self.caught.borrow().clone()
        } else {
            Vec::new()
        };
        let handlers = self.handlers_for(kind, family);
        if caught.is_empty() && handlers.is_empty() {
            return None;
        }
        let made = err.cloned().unwrap_or_else(|| {
            Val::call(
                Val::ext("http-errors", &["createError"]),
                vec![Val::Num(status as f64)],
                Vec::new(),
                None,
            )
        });
        let trying = self.trying.take();
        let clear = |key: &str| self.shared.borrow_mut().remove(key).is_some();
        self.shared
            .borrow_mut()
            .insert(BUSY.to_owned(), Val::Bool(true));
        let mut found = None;
        for (clause, scope) in caught.iter().rev() {
            let record = self.recorded(|| self.catch_clause(clause, scope, &made));
            let passed = clear(PASSED);
            if !passed && !record.replies.is_empty() {
                found = Some(fitting(record.replies, status, 200));
                break;
            }
        }
        for handler in &handlers {
            if found.is_some() {
                break;
            }
            let args = match (kind, family) {
                ("missing", _) => self.exchange(family_name(family)),
                ("errors", "elysia") => {
                    let ctx = Val::map(vec![
                        ("error".to_owned(), made.clone()),
                        ("set".to_owned(), Val::http(Http::Response("elysia"))),
                        ("request".to_owned(), Val::http(Http::Request("fetch"))),
                        ("path".to_owned(), Val::http(Http::Path)),
                    ]);
                    if let Val::Map(map) = &ctx {
                        map.open.set(true);
                    }
                    vec![ctx]
                }
                ("errors", "nest") => vec![made.clone(), Val::http(Http::Context("execution"))],
                _ => {
                    let mut args = vec![made.clone()];
                    args.extend(self.exchange(family_name(family)));
                    args
                }
            };
            if !handler.is_callable() {
                found = Some(Vec::new());
                break;
            }
            // Only Hono starts again with a status of its own.
            let start = if family == "hono" { 200 } else { status };
            let record = self.recorded(|| {
                let done = self.call_val(handler, args, None);
                if !done.is_nothing() && !matches!(done.as_http(), Some(Http::Response(_))) {
                    self.reply_value(&done, if kind == "missing" { 404 } else { start });
                }
            });
            let passed = clear(PASSED);
            if passed && record.replies.is_empty() {
                continue;
            }
            found = Some(fitting(record.replies, status, start));
        }
        clear(BUSY);
        *self.trying.borrow_mut() = trying;
        (!handlers.is_empty() || !caught.is_empty()).then(|| found.unwrap_or_default())
    }

    /// An error without a status: only an answer the application's own code
    /// finds for it is worth telling.
    pub(super) fn unexpected(&self, err: &Val) {
        if !is_error(err) {
            return;
        }
        let family = self.family_now();
        for reply in self
            .own_answer("errors", &family, 500, Some(err))
            .unwrap_or_default()
        {
            if reply.status.is_some_and(|s| (400..500).contains(&s)) {
                self.note(|r| r.reply(reply.status, reply.mime, reply.schema));
            }
        }
    }

    /// The caller is sent to another page. When that is the one to log in on, it
    /// is as good as a 401.
    pub(super) fn sent_to(&self, to: Option<&Val>) {
        let to = to.map(target_text).unwrap_or_default().to_ascii_lowercase();
        let path = to.split(['?', '#']).next().unwrap_or_default();
        let login = path.split(['/', '\'', '"', '`']).any(|word| {
            matches!(
                word,
                "login" | "signin" | "sign-in" | "sign_in" | "log-in" | "log_in" | "logon"
            )
        });
        if !login || !self.following() || self.unsure.get() == 0 {
            return;
        }
        let mut shared = self.shared.borrow_mut();
        let before = shared.get(TURNED).and_then(Val::as_int).unwrap_or(0);
        shared.insert(TURNED.to_owned(), Val::Num((before + 1) as f64));
        drop(shared);
        self.note(|r| r.denies = true);
    }

    /// How often that happened for this operation.
    pub(super) fn sent_away(&self) -> usize {
        let shared = self.shared.borrow();
        let count = shared.get(TURNED).and_then(Val::as_int).unwrap_or(0);
        usize::try_from(count).unwrap_or(0)
    }

    /// The media type of an answer that names none: the Node server of Hono
    /// writes text/plain.
    pub(super) fn bare_mime(&self, at: Option<&Nd>) -> &'static str {
        let rel = at.map(|nd| nd.f.rel.as_str()).unwrap_or_default();
        if self.project.depends_on(rel, "@hono/node-server") {
            "text/plain"
        } else {
            "application/octet-stream"
        }
    }

    pub(super) fn framework_now(&self) -> String {
        let shared = self.shared.borrow();
        shared
            .get("local:%framework")
            .and_then(Val::as_str)
            .unwrap_or_default()
    }

    /// Whether an error handler was asked and gives the error on.
    pub(super) fn gives_on(&self) -> bool {
        let busy = self.shared.borrow().contains_key(BUSY);
        if busy {
            self.shared
                .borrow_mut()
                .insert(PASSED.to_owned(), Val::Bool(true));
        }
        busy
    }

    /// catch (error) { ... }
    pub(super) fn catch_clause(&self, clause: &Nd, scope: &Rc<Scope>, err: &Val) {
        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
        if let Some(name) = clause.field("parameter") {
            self.bind(&name, err.clone(), &inner);
        }
        if let Some(body) = clause.field("body") {
            self.exec(&body, &inner);
        }
    }

    /// Whether a value is of a class, as far as that can be told.
    pub(super) fn instance_of(&self, val: &Val, class: &Val) -> Option<bool> {
        let named = class.ext_name().or_else(|| class.origin());
        let last = named.map(|(_, n)| n.rsplit('.').next().unwrap_or(&n).to_owned());
        let is_word = |name: &str| name.ends_with("Error") || name.ends_with("Exception");
        match (val, class) {
            (Val::Inst(inst), Val::Class(class)) => {
                Some(inst.class.line_up().iter().any(|c| Rc::ptr_eq(c, class)))
            }
            (Val::Inst(inst), _) => {
                let last = last?;
                let bases = inst.class.outside_bases();
                let own = |(_, name): &(String, String)| name.rsplit('.').next() == Some(&last);
                Some(bases.iter().any(own) || last == "Error" && !bases.is_empty())
            }
            // if (!(this instanceof Thing)) return new Thing(options)
            (Val::Nothing, Val::Func(_)) => Some(false),
            (Val::Map(map), Val::Func(func)) if self.is_running(func) => {
                Some(map.get(MADE).is_some())
            }
            (Val::Map(map), _) => {
                let kind = map.get("%error")?.as_str()?;
                match class {
                    Val::Class(_) => Some(false),
                    _ => last.map(|last| last == kind || last == "Error"),
                }
            }
            (Val::Sym(_), _) if is_error(val) => {
                let (of, _, _) = val.as_call()?;
                let (_, own) = of.ext_name().or_else(|| of.origin())?;
                let own = own.rsplit('.').next().unwrap_or(&own).to_owned();
                match class {
                    Val::Class(_) => Some(false),
                    _ => {
                        let last = last?;
                        let base = matches!(last.as_str(), "Error" | "HttpError" | "HttpException");
                        (is_word(&last) || last == "Boom")
                            .then_some(base || own == last || last == "Boom")
                    }
                }
            }
            _ => None,
        }
    }

    /// A part of an error object that a library or the language made.
    pub(super) fn error_part(&self, err: &Val, name: &str) -> Option<Val> {
        if !is_error(err) {
            return None;
        }
        Some(match name {
            "message" | "name" | "stack" | "statusMessage" | "statusText" => {
                Val::shaped(string_schema())
            }
            "status" | "statusCode" => match self.error_status(err) {
                Some(status) => Val::Num(status as f64),
                None => Val::Nothing,
            },
            _ => return None,
        })
    }

    /// Methods of the errors libraries have.
    pub(super) fn error_method(&self, err: &Val, name: &str) -> Option<Val> {
        if !is_error(err) {
            return None;
        }
        let status = self.error_status(err);
        let args = err
            .as_call()
            .map(|(_, args, _)| args.to_vec())
            .unwrap_or_default();
        match name {
            // Hono's own: the response it was given, or its message.
            "getResponse"
                if err.as_call().is_some_and(|(of, _, _)| {
                    of.ext_name()
                        .is_some_and(|(pkg, _)| pkg == "hono/http-exception")
                }) =>
            {
                let given = args.get(1).and_then(|o| o.entry("res"));
                Some(given.unwrap_or_else(|| {
                    reply_map(
                        Some(Val::shaped(string_schema())),
                        status.map(|s| Val::Num(s as f64)),
                        Some("text/plain".to_owned()),
                    )
                }))
            }
            "getStatus" => status.map(|s| Val::Num(s as f64)),
            "getResponse" => Some(match self.nest_error(err) {
                Some(schema) => Val::shaped(schema),
                None => Val::opaque(None),
            }),
            _ => None,
        }
    }

    /// The body Nest makes of an exception of its own.
    pub(super) fn nest_error(&self, err: &Val) -> Option<serde_json::Value> {
        let (args, name) = match err {
            Val::Inst(inst) => {
                let (_, name) = inst
                    .class
                    .outside_bases()
                    .into_iter()
                    .find(|(pkg, _)| pkg == "@nestjs/common")?;
                (Vec::new(), name)
            }
            _ => {
                let (of, args, _) = err.as_call()?;
                let (pkg, name) = of.ext_name()?;
                if pkg != "@nestjs/common" {
                    return None;
                }
                (args.to_vec(), name)
            }
        };
        if let Some(body @ Val::Map(_)) = args.first() {
            return self.sent(body).1;
        }
        let mut props = json!({"message": {"type": "string"}, "statusCode": {"type": "integer"}});
        let mut names = vec!["message", "statusCode"];
        if name != "HttpException" && args.first().is_some_and(|a| !a.is_nothing()) {
            props["error"] = string_schema();
            names.push("error");
        }
        Some(json!({"type": "object", "properties": props, "required": names}))
    }
}

/// The answers that belong to one status; an open one gets it.
fn fitting(mut replies: Vec<Reply>, status: i64, start: i64) -> Vec<Reply> {
    for reply in &mut replies {
        if reply.status.is_none() {
            reply.status = Some(if start == 200 { 200 } else { status });
        }
    }
    if replies.iter().any(|r| r.status == Some(status)) {
        replies.retain(|r| r.status == Some(status));
    }
    replies
}

/// What is known of the address a redirect names.
fn target_text(to: &Val) -> String {
    if let Some(text) = to.as_str() {
        return text;
    }
    for key in ["pathname", "href"] {
        if let Some(text) = to.entry(key).and_then(|t| t.as_str()) {
            return text;
        }
    }
    match to {
        Val::Sym(sym) => match &sym.kind {
            crate::langs::script::value::SymKind::Opaque(text) => text.clone(),
            _ => sym
                .at
                .as_ref()
                .map(|nd| nd.text().to_owned())
                .unwrap_or_default(),
        },
        _ => String::new(),
    }
}

fn family_name(family: &str) -> &'static str {
    match family {
        "koa" => "koa",
        "hono" => "hono",
        "fastify" => "fastify",
        "elysia" => "elysia",
        "nitro" => "nitro",
        "restify" => "restify",
        "adonis" => "adonis",
        _ => "express",
    }
}

/// Whether a value was made to be thrown.
pub(super) fn is_error(val: &Val) -> bool {
    let is_word = |name: &str| {
        let last = name.rsplit('.').next().unwrap_or(name);
        last.ends_with("Error") || last.ends_with("Exception")
    };
    match val {
        Val::Map(map) => map.get("%error").is_some(),
        Val::Inst(inst) => inst
            .class
            .outside_bases()
            .iter()
            .any(|(_, name)| is_word(name)),
        Val::Sym(_) => val.as_call().is_some_and(|(of, _, _)| {
            of.ext_name()
                .or_else(|| of.origin())
                .is_some_and(|(pkg, name)| super::handler::is_error_library(pkg, &name))
        }),
        _ => false,
    }
}
