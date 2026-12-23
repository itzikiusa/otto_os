//! Reads what each route takes and returns, and makes the operations.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use serde_json::json;

use super::calls::next_handler;
use super::ctx::{BodyUse, ParamUse, Rec, ReplyBody, ReplyUse, Style};
use super::eval::{component, Interp};
use super::routes::{Route, Stated};
use super::schema::{is_required, Form, Schemas};
use super::stdlib;
use super::swag;
use super::types::Ty;
use super::value::{FnVal, Fw, Val, K};
use super::{gozero_api, proto, GoRepo, GoSource};
use crate::langs::{Found, LanguageReader, RepoFiles};
use crate::model::{
    is_unknown_schema, object_schema, unknown_schema, Auth, Body, Op, Param, Place, Reply, Request,
    Scheme,
};
use crate::text::{literal_colons, path_shape, to_openapi_path};
use crate::NeedsLook;

pub(crate) struct GoReader;

impl LanguageReader for GoReader {
    fn name(&self) -> &'static str {
        "Go"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["go", "api", "proto"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut found = read_go(repo);
        gozero_api::read(repo, &mut found);
        proto::read(repo, &mut found);
        found
    }
}

/// What running one handler or middleware showed.
#[derive(Clone, Default)]
struct Outcome {
    rec: Rec,
    /// The value could not be followed to a function with a body.
    unread: Option<String>,
    /// Login a known library asks for.
    library: Option<Auth>,
    /// Middleware that comes with a framework.
    stock: bool,
    /// The limit that was reached, when one was.
    cut: Option<&'static str>,
}

type RunKey = ((usize, u32), usize, String, Option<String>);

struct Reader<'a, 'r> {
    interp: &'a mut Interp<'r>,
    schemas: Schemas,
    /// By function, instance, method and the content type set before.
    known: HashMap<RunKey, Outcome>,
}

fn read_go(files: &RepoFiles) -> Found {
    let mut found = Found::default();
    let mut sources = Vec::new();
    for rel in files.sources(&["go"]) {
        if let Some(text) = files.text(rel) {
            sources.push(GoSource {
                rel: rel.to_owned(),
                text: Some(text),
            });
        }
    }
    if sources.is_empty() || files.cancelled() {
        return found;
    }
    let repo = GoRepo::new(files.root(), sources, false);
    let mut interp = Interp::new(&repo);
    interp.cancel = Some(files.cancel_flag());
    interp.discover();
    let routes = interp.routes();
    let mut reader = Reader {
        interp: &mut interp,
        schemas: Schemas::default(),
        known: HashMap::new(),
    };
    let mut documented: BTreeSet<(usize, u32)> = BTreeSet::new();
    let general = swag::general(&repo);
    for route in &routes {
        if files.cancelled() {
            break;
        }
        reader.operations(route, &general, &mut documented, &mut found);
    }
    let Reader { schemas, .. } = reader;
    found.components = schemas.components;
    found.truncated |= interp.log.truncated;
    for need in std::mem::take(&mut interp.log.needs) {
        found.needs_look.push(NeedsLook {
            file: need.file,
            line: need.line,
            text: need.text,
            reason: need.reason,
        });
    }
    swag::unregistered(&repo, &general, &documented, &mut found);
    for (module, (wanted, read)) in repo.substituted.borrow().iter() {
        found.notes.push(format!(
            "{module} {wanted} is not on this computer; {read} was read instead."
        ));
    }
    for (module, wanted) in repo.missing.borrow().iter() {
        found.notes.push(format!(
            "{module} {wanted} is not on this computer, so what it does is not known."
        ));
    }
    say_what_is_missing(&repo, &mut found);
    found
}

/// Name the libraries that could not be read, and never leave an empty result
/// of a web service without a word.
fn say_what_is_missing(repo: &GoRepo, found: &mut Found) {
    if found.ops.is_empty() {
        let module = repo.framework_module();
        let place = module.map(|module| {
            let (file, line, version) = repo.required_at(module).unwrap_or_default();
            (file, line, format!("{module} {version}").trim().to_owned())
        });
        let server = || {
            repo.plain_server()
                .map(|(f, l)| (f, l, "net/http".to_owned()))
        };
        if let Some((file, line, text)) = place.or_else(server) {
            repo.look_for_libraries();
            found.needs_look.push(NeedsLook {
                file,
                line,
                text,
                reason: "This repository uses a web framework, but no route was found. It may \
                         add its routes in a way that is not read."
                    .to_owned(),
            });
        }
    }
    for (module, (wanted, read)) in repo.substituted.borrow().iter() {
        if super::stdlib::is_framework_module(module) {
            continue;
        }
        let (file, line, _) = repo.required_at(module).unwrap_or_default();
        found.needs_look.push(NeedsLook {
            file,
            line,
            text: format!("{module} {wanted}"),
            reason: format!(
                "This version of the library is not on this computer; {read} was read instead. \
                 What comes from it may differ. `go mod download` gets it."
            ),
        });
    }
    let mut missing = repo.missing.borrow().clone();
    // What the frameworks do is known without their code.
    missing.retain(|module, _| !super::stdlib::is_framework_module(module));
    for (module, wanted) in missing {
        let (file, line, _) = repo.required_at(&module).unwrap_or_default();
        found.needs_look.push(NeedsLook {
            file,
            line,
            text: format!("{module} {wanted}"),
            reason: "This library is not on this computer, so routes, prefixes and types that \
                     come from it may be missing. `go mod download` gets it."
                .to_owned(),
        });
    }
}

const TRIED: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE"];

impl Reader<'_, '_> {
    fn operations(
        &mut self,
        route: &Route,
        general: &swag::General,
        documented: &mut BTreeSet<(usize, u32)>,
        found: &mut Found,
    ) {
        let handler = route.handler.as_ref();
        let own_path = self.interp.log.regs[route.reg].stated.own_path;
        self.interp.path = own_path.then(|| route.path.clone());
        let methods = if route.methods.is_empty() {
            let chosen = self.chosen_methods(route);
            if chosen.is_empty() {
                vec!["ANY".to_owned()]
            } else {
                chosen
            }
        } else {
            route.methods.clone()
        };
        for method in methods {
            let mut op = self.operation(route, &method, found);
            let node = handler.and_then(|(val, _)| handler_node(val));
            if let Some(node) = node {
                documented.insert(node.id());
                if let Some(doc) = node.doc() {
                    match swag::parse(&doc) {
                        Some(comment) => {
                            comment.apply(
                                &mut op,
                                general,
                                &node.f,
                                self.interp,
                                &mut self.schemas,
                            );
                        }
                        None if op.description.is_none() => op.description = Some(doc),
                        None => {}
                    }
                }
            }
            if std::mem::take(&mut self.schemas.full) && !found.truncated {
                found.truncated = true;
                found.needs_look.push(NeedsLook {
                    file: op.file.clone(),
                    line: op.line,
                    text: format!("{} {}", op.method, op.path.replace("::", ":")),
                    reason: "Reading stopped at a limit (number of types); from here on types \
                             may be missing."
                        .to_owned(),
                });
            }
            found.ops.push(op);
        }
    }

    /// Methods a handler serves when it looks at the method itself. Empty when
    /// it treats all of them alike.
    fn chosen_methods(&mut self, route: &Route) -> Vec<String> {
        let all: Vec<Val> = route
            .handler
            .iter()
            .chain(&route.before)
            .map(|h| h.0.clone())
            .collect();
        let looks = all.iter().any(|val| {
            handler_node(val).is_some_and(|n| n.text().contains("Method"))
                || self.run(val, TRIED[0], route.app, None).rec.asks_method
        });
        if !looks {
            return Vec::new();
        }
        let refuses = |outcome: &Outcome| {
            // Next to it only checks that come first may answer.
            let statuses: Vec<_> = outcome.rec.replies.iter().map(|r| r.status).collect();
            let fails = |s: &Option<i64>| s.is_some_and(|s| s >= 300);
            // Something else that got the request may have answered as well.
            let alone = outcome.rec.unresolved.is_empty() && !outcome.rec.forwards;
            alone && statuses.contains(&Some(405)) && statuses.iter().all(fails)
        };
        let mut kept = Vec::new();
        for method in TRIED {
            let mut refused = false;
            for (val, _) in &route.before {
                let outcome = self.run(val, method, route.app, None);
                refused |= refuses(&outcome) && !outcome.rec.next;
            }
            if let Some((val, _)) = &route.handler {
                refused |= refuses(&self.run(val, method, route.app, None));
            }
            if !refused {
                kept.push((*method).to_owned());
            }
        }
        if kept.len() == TRIED.len() {
            Vec::new()
        } else {
            kept
        }
    }

    fn operation(&mut self, route: &Route, method: &str, found: &mut Found) -> Op {
        let reg = &self.interp.log.regs[route.reg];
        let stated = reg.stated.clone();
        let braces_only = matches!(
            reg.router.framework,
            "go-net-http" | "go-chi" | "go-gorilla-mux" | "go-huma" | "go-restful"
        );
        let mut op = Op {
            method: method.to_owned(),
            path: if braces_only {
                literal_colons(&route.path)
            } else {
                route.path.clone()
            },
            host: route.host.clone(),
            file: reg.file.clone(),
            line: reg.line,
            framework: framework_name(reg.router.framework).to_owned(),
            summary: stated.summary.clone(),
            description: stated.description.clone(),
            operation_id: stated.operation_id.clone(),
            tags: stated.tags.clone(),
            deprecated: stated.deprecated,
            ..Op::default()
        };
        if let Some(library) = &reg.library {
            op.notes.push(format!("Added by the library {library}."));
        }
        self.schemas.links = stated.links;
        let action = stated.action.then(|| to_openapi_path(&route.path).1);
        self.interp.consumes.clone_from(&stated.consumes);
        self.interp.produces.clone_from(&stated.produces);
        let line = reg.text.clone();
        let run_as = if method == "ANY" { "" } else { method };
        let mut before: Vec<(Outcome, String)> = Vec::new();
        let mut mime: Option<String> = None;
        for (val, text) in &route.before {
            let outcome = self.run(val, run_as, route.app, mime.as_deref());
            mime = outcome.rec.sets_mime.clone().or(mime);
            before.push((outcome, text.clone()));
        }
        let main = match &route.handler {
            Some((val, text)) => {
                op.handler = handler_name(val, text);
                if stated.complete {
                    Outcome::default()
                } else {
                    self.interp.action = action;
                    self.run(val, run_as, route.app, mime.as_deref())
                }
            }
            // Files are served by the framework itself.
            None if stated.complete => Outcome::default(),
            None => Outcome {
                unread: Some("the handler".to_owned()),
                ..Outcome::default()
            },
        };
        let limit = main.cut.or_else(|| before.iter().find_map(|(o, _)| o.cut));
        if let Some(limit) = limit {
            found.truncated = true;
            found.needs_look.push(NeedsLook {
                file: op.file.clone(),
                line: op.line,
                text: line,
                reason: format!(
                    "Reading what runs here stopped at a limit ({limit}); parts of the request \
                     or response may be missing."
                ),
            });
        }
        op.auth = match &stated.auth {
            Some(auth) => auth.clone(),
            None => login(&before, &main),
        };
        let credentials = scheme_headers(&op.auth);
        self.parameters(&mut op, &stated, &before, &main, &credentials);
        self.request(&mut op, &stated, &before, &main, run_as);
        self.replies(&mut op, &stated, &before, &main);
        op.notes.extend(stated.notes.iter().cloned());
        if let Some(what) = &main.unread {
            if !stated.complete {
                op.notes.push(format!("{what} could not be read."));
            }
        }
        for name in main.rec.unresolved.iter().take(5) {
            op.notes.push(format!(
                "The request is given to {name}, which could not be read."
            ));
        }
        if main.rec.forwards {
            op.notes
                .push("The request is passed on to another service.".to_owned());
        }
        op
    }

    // ---- running ---------------------------------------------------------------

    /// Evaluate a handler or middleware with a request context.
    fn run(&mut self, val: &Val, method: &str, app: u32, mime: Option<&str>) -> Outcome {
        let mime = mime.map(str::to_owned);
        let key = val.func().map(|f| {
            let instance = Rc::as_ptr(f) as usize;
            (f.node.id(), instance, method.to_owned(), mime.clone())
        });
        // These say more about the request than the key does.
        let special = self.interp.action.is_some()
            || !self.interp.consumes.is_empty()
            || !self.interp.produces.is_empty()
            || self.interp.path.is_some();
        let key = key.filter(|_| !special);
        if let Some(known) = key.as_ref().and_then(|k| self.known.get(k)) {
            return known.clone();
        }
        let mut out = Outcome {
            library: self.library_login(val),
            stock: val
                .func()
                .is_some_and(|f| stdlib::is_framework(&f.node.f.pkg)),
            ..Outcome::default()
        };
        self.interp.refill();
        self.interp.st.mime = mime;
        method.clone_into(&mut self.interp.method);
        self.interp.rec = Some(Rec::default());
        let (read, returned) = match self.interp.action.take() {
            Some(names) => self.interp.run_action(val, &names),
            None => self.invoke(val, 0),
        };
        if !read {
            out.unread = Some(extern_name(val).unwrap_or_else(|| "The handler".to_owned()));
        }
        self.returned_errors(val, &returned, app);
        out.cut = self.interp.cut.take().map(|(limit, _)| limit);
        let mut rec = self.interp.rec.take().unwrap_or_default();
        if let Some(node) = handler_node(val).filter(|_| rec.bearer) {
            let text = node.text();
            if text.contains("\"Basic") {
                rec.basic = true;
                rec.bearer = text.contains("\"Bearer");
            }
        }
        let sent: Vec<Option<i64>> = rec
            .replies
            .iter()
            .filter(|r| !r.tentative)
            .map(|r| r.status)
            .collect();
        // A status that was only set is an answer of its own when no body followed.
        rec.replies
            .retain(|r| !r.tentative || !(sent.contains(&r.status) || sent.contains(&None)));
        out.rec = rec;
        self.interp.method.clear();
        if let Some(key) = key {
            self.known.insert(key, out.clone());
        }
        out
    }

    /// Call a handler value with arguments of the types it asks for. The flag
    /// tells whether a function body was found.
    fn invoke(&mut self, val: &Val, depth: u8) -> (bool, Val) {
        let val = &val.real();
        if depth > 6 {
            return (false, Val::unknown());
        }
        match &val.k {
            K::OneOf(all) => {
                let mut read = false;
                let mut results = Vec::new();
                for one in all.iter() {
                    let (one_read, result) = self.invoke(one, depth + 1);
                    read |= one_read;
                    results.push(result);
                }
                (read, Val::one_of(results))
            }
            K::Func(f) if f.node.field("body").is_some() => {
                let args = self.arguments(f);
                let result = self.interp.call_fn(f, args, None);
                // `func(next) handler` and handlers that make the handler.
                let mut inner = Vec::new();
                for option in result.options() {
                    if matches!(option.k, K::Func(_)) || self.serves(&option) {
                        inner.push(option);
                    }
                }
                if inner.is_empty() {
                    return (true, result);
                }
                self.invoke(&Val::one_of(inner), depth + 1)
            }
            K::Func(_) => (false, Val::unknown()),
            K::Ret(f, index) => {
                let all = self.interp.call_fn(f, Vec::new(), None);
                let one = component(&all, *index);
                if matches!(one.k, K::Ret(..)) {
                    return (false, Val::unknown());
                }
                self.invoke(&one, depth + 1)
            }
            _ if self.serves(val) => match self.interp.method_value(val, "ServeHTTP") {
                Some(method) => self.invoke(&method, depth + 1),
                None => (false, Val::unknown()),
            },
            _ => (false, Val::unknown()),
        }
    }

    /// Whether a value is an `http.Handler` of its own type.
    fn serves(&self, val: &Val) -> bool {
        let val = &val.real();
        val.ty.named().is_some()
            && !matches!(val.k, K::Router(_) | K::Extern(_) | K::Nil)
            && matches!(
                self.interp.repo.method(&val.ty, "ServeHTTP"),
                Some(super::types::Method::Decl(..))
            )
    }

    fn arguments(&self, f: &FnVal) -> Vec<Val> {
        let repo = self.interp.repo;
        GoRepo::params(&f.node)
            .into_iter()
            .map(|(_, node, _)| {
                let ty = node.map_or(Ty::Unknown, |n| repo.ty(&n, &f.binds));
                if let Some(fw) = stdlib::ctx_type(&ty) {
                    return Val::with(ty, K::Ctx(fw));
                }
                if stdlib::is_handler_type(&ty) || is_chain(&ty) {
                    return next_handler();
                }
                if let Ty::Func(sig, binds) = repo.underlying(&ty) {
                    let takes_ctx = GoRepo::params(&sig).iter().any(|(_, node, _)| {
                        node.as_ref()
                            .is_some_and(|n| stdlib::ctx_type(&repo.ty(n, &binds)).is_some())
                    });
                    if takes_ctx {
                        return next_handler();
                    }
                }
                Val::of(ty)
            })
            .collect()
    }

    /// Errors a Fiber or Echo handler returns become answers in the
    /// application's error handler.
    fn returned_errors(&mut self, val: &Val, returned: &Val, app: u32) {
        let Some(fw) = self.context_of(val) else {
            return;
        };
        if !matches!(fw, Fw::Fiber | Fw::Echo) {
            return;
        }
        let mut seen: Vec<Option<i64>> = Vec::new();
        for option in returned.options().iter().map(Val::real) {
            let is_error = option.ty.is_error()
                || option
                    .ty
                    .named()
                    .is_some_and(|n| matches!(n.name.as_str(), "Error" | "HTTPError"))
                || matches!(option.k, K::Struct { .. });
            if matches!(option.k, K::Sent | K::Nil) || !is_error {
                continue;
            }
            let code = option.known_field("Code").and_then(Val::as_int);
            if seen.contains(&code) {
                continue;
            }
            seen.push(code);
            let own = self
                .interp
                .log
                .apps
                .get(app as usize)
                .and_then(|a| a.error_handler.clone());
            let handled = own.as_ref().and_then(Val::func).map(Rc::clone);
            if let Some(f) = handled.filter(|f| f.node.field("body").is_some()) {
                let args = GoRepo::params(&f.node)
                    .into_iter()
                    .map(|(_, node, _)| {
                        let ty = node.map_or(Ty::Unknown, |n| self.interp.repo.ty(&n, &f.binds));
                        match stdlib::ctx_type(&ty) {
                            Some(fw) => Val::with(ty, K::Ctx(fw)),
                            None => option.clone(),
                        }
                    })
                    .collect();
                self.interp.st = super::eval::State::default();
                self.interp.call_fn(&f, args, None);
                continue;
            }
            let status = Val::int(code.unwrap_or(500));
            let (mime, body) = if own.is_some() {
                ("application/json", ReplyBody::Unknown)
            } else if fw == Fw::Fiber {
                ("text/plain", ReplyBody::Value(Val::of(Ty::Basic("string"))))
            } else {
                let message = option
                    .known_field("Message")
                    .cloned()
                    .unwrap_or_else(|| Val::of(Ty::Basic("string")));
                let entry = (Val::str("message"), message);
                let map = Ty::Map(Rc::new(Ty::Basic("string")), Rc::new(Ty::Any));
                (
                    "application/json",
                    ReplyBody::Value(Val::with(map, K::Map(Rc::new(vec![entry])))),
                )
            };
            self.interp.reply(Some(&status), Some(mime), body);
        }
    }

    fn context_of(&self, val: &Val) -> Option<Fw> {
        let val = &val.real();
        val.options().iter().find_map(|one| {
            let f = one.func()?;
            let own = GoRepo::params(&f.node)
                .into_iter()
                .find_map(|(_, node, _)| stdlib::ctx_type(&self.interp.repo.ty(&node?, &f.binds)));
            own.or_else(|| {
                // Middleware of the `func(next) handler` kind.
                let result = self.interp.repo.result_type(&f.node, &f.binds);
                result
                    .is_named(
                        |p| p.contains("labstack/echo") || p == "echo",
                        &["HandlerFunc"],
                    )
                    .then_some(Fw::Echo)
            })
        })
    }

    /// Login of a library, with the places its settings name.
    fn library_login(&self, val: &Val) -> Option<Auth> {
        let val = &val.real();
        let mut places = Vec::new();
        for one in val.options() {
            match &one.k {
                K::Extern(e) => {
                    if let Some((_, args)) = self.interp.made.get(&(Rc::as_ptr(e) as usize)) {
                        args.iter().for_each(|a| self.places(a, &mut places, 0));
                    }
                }
                K::Func(f) if f.node.f.external => {
                    let mut captured: Vec<_> = f.captured.iter().collect();
                    captured.sort_by_key(|(name, _)| *name);
                    for (_, v) in captured {
                        self.places(v, &mut places, 0);
                    }
                }
                _ => {}
            }
        }
        login_by_name(val, &places)
    }

    fn places(&self, setting: &Val, out: &mut Vec<Scheme>, depth: u8) {
        let add = |text: &str, out: &mut Vec<Scheme>| {
            for scheme in looked_up(text) {
                if !out.contains(&scheme) {
                    out.push(scheme);
                }
            }
        };
        match &setting.k {
            K::Struct { fields, .. } => {
                for (name, val) in fields.iter() {
                    match name.as_str() {
                        "KeyLookup" | "TokenLookup" => add(val.as_str().unwrap_or(""), out),
                        "Extractor" | "Extractors" if depth < 4 => self.places(val, out, depth + 1),
                        _ => {}
                    }
                }
            }
            K::List(items) | K::Tuple(items) if depth < 4 => {
                items.iter().for_each(|i| self.places(i, out, depth + 1));
            }
            // `extractors.FromHeader("X-Key")`
            K::Extern(e) => {
                let Some((_, args)) = self.interp.made.get(&(Rc::as_ptr(e) as usize)) else {
                    return;
                };
                let first = args.first().and_then(Val::as_str).unwrap_or("");
                match e.1.as_str() {
                    "FromAuthHeader" => add(&format!("header:Authorization:{first}"), out),
                    "FromHeader" => add(&format!("header:{first}"), out),
                    "FromQuery" => add(&format!("query:{first}"), out),
                    "FromCookie" => add(&format!("cookie:{first}"), out),
                    "Chain" if depth < 4 => {
                        args.iter().for_each(|a| self.places(a, out, depth + 1));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ---- putting an operation together --------------------------------------------

    fn parameters(
        &mut self,
        op: &mut Op,
        stated: &Stated,
        before: &[(Outcome, String)],
        main: &Outcome,
        credentials: &[(Place, String)],
    ) {
        // What a framework's own middleware looks at (a request id, headers of
        // caches) is not something this route asks for.
        let own = before.iter().filter(|(o, _)| !o.stock);
        let read = main
            .rec
            .params
            .iter()
            .chain(own.flat_map(|(o, _)| o.rec.params.iter()));
        let mut all: Vec<ParamUse> = stated.params.clone();
        for param in read {
            let known = all.iter().any(|p| {
                p.place == param.place
                    && if p.place == Place::Header {
                        p.name.eq_ignore_ascii_case(&param.name)
                    } else {
                        p.name == param.name
                    }
            });
            if !known {
                all.push(param.clone());
            }
        }
        for param in &all {
            let is_login = credentials.iter().any(|(place, name)| {
                *place == param.place && name.eq_ignore_ascii_case(&param.name)
            });
            if is_login {
                continue;
            }
            let schema = self.schemas.of_param(self.interp, param);
            op.params.push(Param {
                place: param.place,
                name: param.name.clone(),
                schema,
                required: param.place == Place::Path || is_required(&param.rules),
                description: param.description.clone(),
            });
        }
    }

    fn request(
        &mut self,
        op: &mut Op,
        stated: &Stated,
        before: &[(Outcome, String)],
        main: &Outcome,
        method: &str,
    ) {
        let mut uses: Vec<&BodyUse> = stated.bodies.iter().chain(&main.rec.bodies).collect();
        if uses.is_empty() {
            uses.extend(before.iter().flat_map(|(o, _)| o.rec.bodies.iter()));
        }
        let mut bodies: Vec<Body> = Vec::new();
        let mut fields: Vec<(String, bool, &Ty, bool)> = Vec::new();
        let mut raw = false;
        let mut required = false;
        for one in uses {
            match one {
                BodyUse::Typed {
                    mime,
                    ty,
                    skip,
                    style,
                } => {
                    let schema =
                        self.schemas
                            .of_body(self.interp, ty, skip, Form::of(mime, *style));
                    required = true;
                    let known = bodies.iter().any(|b| b.mime == *mime && b.schema == schema);
                    if !known {
                        bodies.push(Body {
                            mime: (*mime).to_owned(),
                            schema,
                        });
                    }
                }
                BodyUse::Field {
                    name,
                    file,
                    ty,
                    required: needed,
                } => {
                    required |= needed;
                    match fields.iter_mut().find(|f| f.0 == *name) {
                        Some(slot) => slot.1 |= file,
                        None => fields.push((name.clone(), *file, ty, *needed)),
                    }
                }
                BodyUse::Raw => raw = true,
            }
        }
        if !fields.is_empty() {
            let mime = if fields.iter().any(|f| f.1) {
                "multipart/form-data"
            } else {
                "application/x-www-form-urlencoded"
            };
            let mut properties = Vec::new();
            let mut needed = Vec::new();
            for (name, file, ty, must) in fields {
                let schema = if file {
                    let one = json!({"type": "string", "format": "binary"});
                    match ty {
                        Ty::Slice(_) => json!({"type": "array", "items": one}),
                        _ => one,
                    }
                } else {
                    self.schemas
                        .of_type(self.interp, ty, Form::of(mime, Style::Plain))
                };
                if must {
                    needed.push(name.clone());
                }
                properties.push((name, schema));
            }
            bodies.push(Body {
                mime: mime.to_owned(),
                schema: object_schema(properties, needed),
            });
        }
        // A typed body says more than one without a type.
        if bodies.iter().any(|b| !is_unknown_schema(&b.schema)) {
            bodies.retain(|b| !is_unknown_schema(&b.schema));
        }
        let carries = !matches!(method, "GET" | "HEAD" | "OPTIONS" | "DELETE" | "TRACE" | "");
        let hidden = !stated.complete
            && (main.unread.is_some() || main.rec.forwards || !main.rec.unresolved.is_empty());
        op.request = if bodies.iter().any(|b| !is_unknown_schema(&b.schema)) {
            Request::Bodies { bodies, required }
        } else if raw || !bodies.is_empty() || (carries && hidden) {
            Request::Unknown
        } else {
            Request::None
        };
    }

    fn replies(
        &mut self,
        op: &mut Op,
        stated: &Stated,
        before: &[(Outcome, String)],
        main: &Outcome,
    ) {
        let hidden = main.unread.is_some()
            || main.rec.forwards
            || !main.rec.unresolved.is_empty()
            || main.cut.is_some();
        let has_body = |r: &&ReplyUse| !matches!(r.body, ReplyBody::None);
        // A status that is only named is described by the handler's own answer.
        let mut said: BTreeSet<Option<i64>> = BTreeSet::new();
        for one in &stated.replies {
            let told = main.rec.replies.iter().filter(has_body);
            if has_body(&one) || !told.clone().any(|r| r.status == one.status) {
                self.push_reply(op, one);
                said.insert(one.status);
            }
        }
        for one in &main.rec.replies {
            if !said.contains(&one.status) {
                self.push_reply(op, one);
            }
        }
        if op.replies.is_empty() && !stated.complete {
            op.replies.push(if hidden {
                Reply {
                    status: None,
                    mime: None,
                    schema: None,
                    unknown: true,
                }
            } else {
                // A handler that writes nothing answers 200.
                Reply {
                    status: Some(200),
                    mime: None,
                    schema: None,
                    unknown: false,
                }
            });
        } else if main.rec.forwards {
            op.replies.push(Reply {
                status: None,
                mime: None,
                schema: None,
                unknown: true,
            });
        }
        let bad = Some(400);
        if main.rec.checks_body && !op.replies.iter().any(|r| r.status == bad) {
            op.replies.push(Reply {
                status: bad,
                mime: None,
                schema: None,
                unknown: false,
            });
        }
        for (outcome, _) in before {
            for one in &outcome.rec.replies {
                self.push_reply(op, one);
            }
        }
    }

    fn push_reply(&mut self, op: &mut Op, one: &ReplyUse) {
        let empty = matches!(one.status, Some(204 | 304)) || one.status.is_some_and(|s| s < 200);
        let mut mime = one.mime.clone();
        let words = op.framework == "iris" && one.status.is_some_and(|s| s >= 400);
        let (schema, unknown) = match &one.body {
            _ if empty => (None, false),
            // Iris fills an empty error with the words of its status.
            ReplyBody::None if words => {
                mime = Some("text/plain".to_owned());
                (Some(json!({"type": "string"})), false)
            }
            ReplyBody::None => (None, false),
            ReplyBody::File => (Some(file_schema(mime.as_deref())), false),
            ReplyBody::Unknown => (Some(unknown_schema()), true),
            ReplyBody::Value(val) => {
                // The bytes can be JSON whatever the header calls them.
                let written = match &val.k {
                    K::Encoded(_, form) => Some((*form).to_owned()),
                    _ => mime.clone(),
                };
                let form = Form::of(written.as_deref().unwrap_or("application/json"), one.style);
                mime = mime.or(written);
                let schema = self.schemas.of_value(self.interp, val, form);
                let unknown = is_unknown_schema(&schema);
                (Some(schema), unknown)
            }
        };
        let known = op.replies.iter().any(|r| {
            r.status == one.status && r.schema == schema && (r.mime == mime || schema.is_none())
        });
        if !known {
            op.replies.push(Reply {
                status: one.status,
                mime: mime.filter(|_| schema.is_some()),
                schema,
                unknown,
            });
        }
    }
}

/// `*restful.FilterChain` and Iris or Beego types that carry the next handler.
fn is_chain(ty: &Ty) -> bool {
    ty.is_named(stdlib::is_restful, &["FilterChain"])
        || ty.is_named(stdlib::is_beego, &["FilterFunc", "HandleFunc"])
}

pub(super) fn framework_name(internal: &str) -> &str {
    match internal {
        "go-restful" | "go-zero" => internal,
        other => other.strip_prefix("go-").unwrap_or(other),
    }
}

/// The function a handler value leads to.
fn handler_node(val: &Val) -> Option<crate::ast::Nd> {
    val.options().iter().find_map(|v| match &v.k {
        K::Func(f) | K::Ret(f, _) => Some(f.node.clone()),
        _ => None,
    })
}

/// `orders.Create` from the text of the argument, or the function's own name.
fn handler_name(val: &Val, text: &str) -> String {
    let text = text.trim();
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '&' | '*'));
    if plain {
        return text.trim_start_matches(['&', '*']).to_owned();
    }
    val.options()
        .iter()
        .find_map(|v| match &v.k {
            K::Func(f) | K::Ret(f, _) if !f.name.is_empty() => Some(f.name.clone()),
            _ => None,
        })
        .unwrap_or_else(|| {
            // `wrap(h.Create)` is named after what it wraps.
            text.rsplit(['(', ',', ' '])
                .find_map(|part| {
                    let part = part.trim_end_matches([')', ';']);
                    let fine = part.contains('.')
                        && part
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_'));
                    fine.then(|| part.to_owned())
                })
                .unwrap_or_default()
        })
}

fn extern_name(val: &Val) -> Option<String> {
    val.options().iter().find_map(|v| match &v.k {
        K::Extern(e) => Some(if e.0.is_empty() {
            e.1.clone()
        } else {
            format!("{}.{}", e.0, e.1)
        }),
        K::Func(f) => Some(format!("{}.{}", f.node.f.pkg, f.name)),
        _ => None,
    })
}

// ------------------------------------------------------------------- login

/// Library middleware that never decides who may call.
const HARMLESS: &[&str] = &[
    "cors",
    "recover",
    "logger",
    "logging",
    "log",
    "compress",
    "gzip",
    "requestid",
    "request_id",
    "timeout",
    "limit",
    "throttle",
    "pprof",
    "otel",
    "trace",
    "tracing",
    "prometheus",
    "metrics",
    "monitor",
    "etag",
    "cache",
    "favicon",
    "helmet",
    "secure",
    "realip",
    "cleanpath",
    "stripslashes",
    "trailingslash",
    "heartbeat",
    "nocache",
    "swagger",
    "static",
    "proxy",
    "expvar",
    "redirect",
    "rewrite",
    "encrypt",
    "earlydata",
    "skip",
    "bodydump",
    "decompress",
    "contenttype",
    "charset",
    "sentry",
    "newrelic",
    "healthcheck",
    "idempotency",
    "location",
    "pretty",
    "i18n",
    "i18nware",
];

fn bearer() -> Auth {
    Auth::Schemes {
        any_of: vec![vec![Scheme::Bearer]],
        optional: false,
    }
}

/// The body of an answer that is a file.
fn file_schema(mime: Option<&str>) -> serde_json::Value {
    match mime {
        Some(m) if m.starts_with("text/") => json!({"type": "string"}),
        Some("application/json") => json!({}),
        _ => json!({"type": "string", "format": "binary"}),
    }
}

/// Schemes of a setting such as `header:X-Key,query:key,cookie:key`, which
/// key and token libraries share.
fn looked_up(text: &str) -> Vec<Scheme> {
    let mut out = Vec::new();
    for part in text.split(',') {
        let mut words = part.split(':').map(str::trim);
        let (Some(place), Some(name)) = (words.next(), words.next()) else {
            continue;
        };
        let scheme = match place {
            "header" if name.eq_ignore_ascii_case("authorization") => match words.next() {
                Some(p) if p.eq_ignore_ascii_case("basic") => Scheme::Basic,
                _ => Scheme::Bearer,
            },
            "header" => Scheme::Header(name.to_owned()),
            "query" => Scheme::Query(name.to_owned()),
            "cookie" => Scheme::Cookie(name.to_owned()),
            _ => continue,
        };
        if !name.is_empty() && !out.contains(&scheme) {
            out.push(scheme);
        }
    }
    out
}

/// Login asked for by middleware of a well-known library, from its name.
/// `places` is where its settings look for the key.
fn login_by_name(val: &Val, places: &[Scheme]) -> Option<Auth> {
    val.options().iter().find_map(|one| {
        let (pkg, name) = match &one.k {
            K::Extern(e) => (e.0.clone(), e.1.clone()),
            K::Func(f) if f.node.f.external => (f.node.f.pkg.clone(), f.name.clone()),
            _ => return None,
        };
        let last = format!(
            "{} {}",
            pkg.rsplit('/').take(2).collect::<Vec<_>>().join(" "),
            name
        )
        .to_ascii_lowercase();
        if last.contains("basicauth") || last.contains("basic_auth") {
            return Some(Auth::Schemes {
                any_of: vec![vec![Scheme::Basic]],
                optional: false,
            });
        }
        if last.contains("jwt") || last.contains("paseto") || last.contains("keyauth") {
            if places.is_empty() {
                return Some(bearer());
            }
            return Some(Auth::Schemes {
                any_of: places.iter().map(|s| vec![s.clone()]).collect(),
                optional: false,
            });
        }
        None
    })
}

fn sounds_like_login(text: &str) -> bool {
    crate::text::detect_auth_hint_from_text(text).is_some()
}

/// Names of headers and cookies that carry a login.
fn is_credential(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("csrf") || lower.contains("xsrf") {
        return false;
    }
    [
        "authorization",
        "token",
        "api-key",
        "apikey",
        "api_key",
        "auth",
        "session",
        "secret",
        "jwt",
        "signature",
        "credential",
        "sid",
        "password",
    ]
    .iter()
    .any(|w| match *w {
        "sid" => lower == "sid" || lower.ends_with("-sid") || lower.ends_with("_sid"),
        w => lower.contains(w),
    })
}

/// Schemes one function asks for: each credential it reads is an alternative.
fn own_schemes(outcome: &Outcome) -> Vec<Scheme> {
    let refuses = outcome
        .rec
        .replies
        .iter()
        .any(|r| matches!(r.status, Some(401 | 403)));
    if !refuses {
        return Vec::new();
    }
    let mut out = Vec::new();
    for param in &outcome.rec.params {
        let scheme = match param.place {
            Place::Header if param.name.eq_ignore_ascii_case("authorization") => {
                if outcome.rec.basic {
                    out.push(Scheme::Basic);
                }
                if outcome.rec.basic && !outcome.rec.bearer {
                    continue;
                }
                Scheme::Bearer
            }
            Place::Header if is_credential(&param.name) => Scheme::Header(param.name.clone()),
            Place::Cookie if is_credential(&param.name) => Scheme::Cookie(param.name.clone()),
            Place::Query if is_credential(&param.name) => Scheme::Query(param.name.clone()),
            _ => continue,
        };
        if !out.contains(&scheme) {
            out.push(scheme);
        }
    }
    out
}

/// What a route asks for before it answers. Several checks in a row are all
/// needed; one check that looks in several places accepts any of them.
fn login(before: &[(Outcome, String)], main: &Outcome) -> Auth {
    let mut any_of: Vec<Vec<Scheme>> = vec![Vec::new()];
    let mut unknown = false;
    let mut add = |alternatives: Vec<Scheme>| {
        if alternatives.is_empty() {
            return;
        }
        let mut next: Vec<Vec<Scheme>> = Vec::new();
        for set in &any_of {
            for scheme in &alternatives {
                let mut set = set.clone();
                if !set.contains(scheme) {
                    set.push(scheme.clone());
                }
                set.sort();
                if !next.contains(&set) {
                    next.push(set);
                }
            }
        }
        any_of = next;
    };
    for (outcome, text) in before {
        if let Some(Auth::Schemes { any_of, .. }) = &outcome.library {
            add(any_of.iter().flatten().cloned().collect());
            continue;
        }
        let schemes = own_schemes(outcome);
        if !schemes.is_empty() {
            add(schemes);
            continue;
        }
        let name = outcome.unread.as_deref().unwrap_or("");
        let lower = name.to_ascii_lowercase();
        let harmless = HARMLESS.iter().any(|h| lower.contains(h));
        let refuses = outcome
            .rec
            .replies
            .iter()
            .any(|r| matches!(r.status, Some(401 | 403)));
        let hidden = outcome.unread.is_some() || !outcome.rec.unresolved.is_empty();
        if refuses || (hidden && (!harmless || sounds_like_login(text))) {
            unknown = true;
        }
    }
    add(own_schemes(main));
    let known = any_of.iter().any(|set| !set.is_empty());
    if known {
        Auth::Schemes {
            any_of,
            optional: false,
        }
    } else if unknown || main.unread.is_some() {
        Auth::Unknown
    } else {
        Auth::None
    }
}

/// Parameters that are the login itself.
fn scheme_headers(auth: &Auth) -> Vec<(Place, String)> {
    let Auth::Schemes { any_of, .. } = auth else {
        return Vec::new();
    };
    any_of
        .iter()
        .flatten()
        .map(|scheme| match scheme {
            Scheme::Bearer | Scheme::Basic => (Place::Header, "Authorization".to_owned()),
            Scheme::Header(name) => (Place::Header, name.clone()),
            Scheme::Cookie(name) => (Place::Cookie, name.clone()),
            Scheme::Query(name) => (Place::Query, name.clone()),
        })
        .collect()
}

/// Whether an operation is already there, whatever its parameters are called.
pub(super) fn has_operation(found: &Found, method: &str, path: &str) -> bool {
    let wanted = path_shape(&to_openapi_path(path).0);
    found.ops.iter().any(|o| {
        (o.method == method || o.method == "ANY")
            && path_shape(&to_openapi_path(&o.path).0) == wanted
    })
}
