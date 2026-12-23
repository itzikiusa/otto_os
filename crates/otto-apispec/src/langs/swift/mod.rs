//! Swift: Vapor, Hummingbird, Kitura, Perfect, and any other code with routes
//! of a familiar shape.

mod body;
mod host;
mod items;
mod schema;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use self::body::SwiftBody;
use self::host::{imported, typed_middleware, SwiftHost};
use self::schema::Swift;
use super::tokens::eval::{Guard, Hit, Interp};
use super::tokens::generic;
use super::tokens::lex::Tok;
use super::tokens::out::{
    add_body, add_hints, add_param, add_reply, binary, describe, empty, param, placeholders, reply,
    template, unread, Login, Sink, Style, JSON,
};
use super::tokens::scan::{called, fill, Scan};
use super::tokens::syn::{walk_all, Func, Program, Ty, E, X};
use super::tokens::value::{Rec, V};
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{Op, Place, Request, Scheme};

/// Files of a folder are of any type.
const ANY_FILE: &str = "*/*";

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("Vapor", "Vapor"),
    ("Hummingbird", "Hummingbird"),
    ("HummingbirdRouter", "Hummingbird"),
    ("Kitura", "Kitura"),
    ("PerfectHTTP", "Perfect"),
    ("PerfectHTTPServer", "Perfect"),
];

pub(crate) struct SwiftReader;

impl LanguageReader for SwiftReader {
    fn name(&self) -> &'static str {
        "Swift"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["swift"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut p = Program::default();
        for rel in repo.sources(&["swift"]) {
            if own(rel) {
                if let Some(text) = repo.text(rel) {
                    items::add_file(&mut p, rel, &text);
                }
            }
        }
        read_program(&p)
    }
}

/// Whether a file is part of the program, not a test or a downloaded package.
fn own(rel: &str) -> bool {
    let mut dirs = rel.split('/').rev();
    let name = dirs.next().unwrap_or("");
    name != "Package.swift"
        && !dirs.any(|d| matches!(d, ".build" | "Tests" | "Pods" | "Carthage" | "checkouts"))
}

pub(crate) fn read_program(p: &Program) -> Found {
    let host = SwiftHost::new(p);
    let mut sink = Sink::new(p, &Swift);
    let mut it = Interp::new(p, &host);
    it.run();
    for hit in it.hits() {
        operation(&mut sink, &hit);
    }
    sink.looks_of(&it);
    tables(&mut sink);
    for raw in generic::find(p, &|file| imported(p, file).is_some()) {
        let mut op = start(&sink, "generic", raw.file, raw.line, &raw.path);
        op.handler.clone_from(&raw.name);
        match &raw.handler {
            Some(f) => details(&mut sink, &mut op, f, "generic", &raw.methods, &[]),
            None => unknown(&mut op),
        }
        sink.add(&op, &raw.methods);
    }
    sink.nothing(USED);
    sink.found
}

fn start(sink: &Sink<'_>, fw: &str, file: u32, line: u32, path: &str) -> Op {
    let style = Style {
        colon: true,
        types: false,
    };
    let (path, hints) = template(path, style);
    let mut op = Op {
        path,
        file: sink.p.rel(file).to_owned(),
        line,
        framework: fw.to_owned(),
        ..Op::default()
    };
    add_hints(&mut op, &hints);
    op
}

fn unknown(op: &mut Op) {
    op.request = Request::Unknown;
    op.replies = vec![unread(None)];
}

fn is_set(extra: &V, name: &str) -> bool {
    matches!(extra, V::Rec(r) if matches!(r.get(name), V::Bool(true)))
}

fn operation(sink: &mut Sink<'_>, hit: &Hit) {
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let route = &hit.route;
    let mut op = start(sink, hit.fw, route.file, route.line, &whole);
    if hit.loose {
        op.notes.push(
            "It was not seen where this router is served, so a prefix may be missing.".to_owned(),
        );
    }
    if is_set(&route.extra, "files") {
        op.summary = Some("Static files".to_owned());
        op.replies = vec![reply(200, ANY_FILE, binary())];
        op.auth = sink.auth(&hit.guards, Vec::new());
        sink.add(&op, &route.methods);
        return;
    }
    let func = route.handler.fun().cloned();
    if is_set(&route.extra, "socket") {
        op.handler = func.map(|f| f.title()).unwrap_or_default();
        op.replies = vec![empty(101)];
        op.auth = super::tokens::out::combine(logins(sink, &hit.guards, false));
        op.notes.push("A WebSocket.".to_owned());
        sink.add(&op, &route.methods);
        return;
    }
    match &func {
        Some(f) => {
            op.handler = f.title();
            if is_set(&route.extra, "codable") {
                codable(sink, &mut op, f, hit);
            } else {
                details(sink, &mut op, f, hit.fw, &route.methods, &hit.guards);
                typed_route(sink, &mut op, f, hit);
            }
        }
        None => {
            unknown(&mut op);
            op.auth = super::tokens::out::combine(logins(sink, &hit.guards, false));
        }
    }
    if let V::Rec(r) = &route.extra {
        told(&mut op, r);
    }
    sink.add(&op, &route.methods);
}

/// What was said about the route after it was added.
fn told(op: &mut Op, r: &Rec) {
    if let Some(summary) = r.get("summary").text() {
        op.summary = Some(summary);
    }
    if let Some(description) = r.get("description").text() {
        op.description = Some(description);
    }
}

fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    fw: &str,
    methods: &[String],
    guards: &[Guard],
) {
    let body = SwiftBody::new(placeholders(&op.path), f);
    let mut s = Scan::new(sink, &body, fw, methods, f);
    s.run(f);
    let mut taken = s.out;
    let more = logins(sink, guards, body.required.get());
    // Reading the header by hand says less than a guard does.
    if more.iter().any(|l| matches!(l, Login::Needs(_))) {
        taken.logins.clear();
    }
    fill(op, taken, more);
    if op.replies.is_empty() {
        op.replies.push(match fw {
            "perfect" => empty(200),
            _ => unread(None),
        });
    }
    describe(op, f.doc.as_deref());
}

/// The kind of login a type of the program or of a framework checks.
fn scheme_of(p: &Program, name: &str) -> Option<Scheme> {
    let name = name
        .trim_end_matches(".authenticator")
        .trim_end_matches(".middleware");
    let last = name.rsplit('.').next().unwrap_or(name);
    if last.ends_with("essionAuthenticator") {
        return Some(Scheme::Cookie("vapor-session".to_owned()));
    }
    let is = |names: &[&str]| p.is_a(last, names);
    if is(&[
        "ModelTokenAuthenticatable",
        "BearerAuthenticator",
        "AsyncBearerAuthenticator",
        "JWTAuthenticator",
        "AsyncJWTAuthenticator",
        "TypeSafeJWT",
        "HBBearerAuthenticator",
    ]) {
        return Some(Scheme::Bearer);
    }
    if is(&[
        "ModelAuthenticatable",
        "BasicAuthenticator",
        "AsyncBasicAuthenticator",
        "TypeSafeHTTPBasic",
        "CredentialsHTTPBasic",
    ]) {
        return Some(Scheme::Basic);
    }
    let by_header = p.methods(last).find_map(|f| in_headers(&f.src));
    by_header.or_else(|| {
        let lower = last.to_ascii_lowercase();
        let known = !p.types.contains_key(last);
        if known && lower.contains("basic") {
            return Some(Scheme::Basic);
        }
        (known && (lower.contains("jwt") || lower.contains("bearer"))).then_some(Scheme::Bearer)
    })
}

/// `request.headers.bearer` and its other forms.
fn in_headers(toks: &[Tok]) -> Option<Scheme> {
    for (i, t) in toks.iter().enumerate() {
        let after = i > 1 && toks[i - 2].is("headers");
        let found = match t.id() {
            Some("bearerAuthorization") => Some(Scheme::Bearer),
            Some("basicAuthorization") => Some(Scheme::Basic),
            Some("bearer") if after => Some(Scheme::Bearer),
            Some("basic") if after => Some(Scheme::Basic),
            _ => in_headers(t.kids()),
        };
        if found.is_some() {
            return found;
        }
    }
    None
}

/// Whether a type only logs in who can be; something else turns others away.
fn lenient(p: &Program, name: &str) -> bool {
    let last = name.trim_end_matches(".authenticator");
    let last = last.rsplit('.').next().unwrap_or(last);
    name.ends_with("uthenticator")
        || p.is_a(
            last,
            &[
                "AuthenticatorMiddleware",
                "HBAuthenticator",
                "HBAsyncAuthenticator",
                "BearerAuthenticator",
                "AsyncBearerAuthenticator",
                "BasicAuthenticator",
                "AsyncBasicAuthenticator",
                "JWTAuthenticator",
                "AsyncJWTAuthenticator",
                "RequestAuthenticator",
                "AsyncRequestAuthenticator",
            ],
        )
}

/// The logins the middleware around a route and its handler ask for together.
fn logins(sink: &Sink<'_>, guards: &[Guard], required: bool) -> Vec<Login> {
    let p = sink.p;
    let mut ways: Vec<Scheme> = Vec::new();
    let mut needed = required;
    let mut out = Vec::new();
    for g in guards {
        let name = &*g.name;
        let turns_away = name.ends_with("guardMiddleware")
            || name.ends_with("redirectMiddleware")
            || name.contains("IsAuthenticated");
        if turns_away {
            needed = true;
        } else if lenient(p, name) {
            ways.extend(scheme_of(p, name));
        } else {
            match scheme_of(p, name) {
                Some(scheme) => out.push(Login::Needs(vec![scheme])),
                None => out.push(sink.login(g)),
            }
        }
    }
    ways.sort();
    ways.dedup();
    match (needed, ways.is_empty()) {
        (true, false) => out.push(Login::Needs(ways)),
        (false, false) => out.push(Login::Optional(ways)),
        (true, true) if !out.iter().any(|l| matches!(l, Login::Needs(_))) => {
            out.push(Login::Unclear)
        }
        _ => {}
    }
    out
}

/// Routes whose body is part of their declaration: `post(User.self, at: "x")`
/// in Vapor 3 and the typed routes of Perfect.
fn typed_route(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit) {
    let content = match &hit.route.extra {
        V::Rec(r) => match r.get("content") {
            V::Name(n) => Some(Ty::new(n.rsplit('.').next().unwrap_or(&n), Vec::new())),
            _ => None,
        },
        _ => None,
    };
    if let Some(ty) = content {
        let schema = sink.schema(&ty, hit.route.file);
        add_body(&mut op.request, JSON, schema);
    }
    // One that gets the response writes the answer itself.
    if hit.fw != "perfect" || f.params.iter().any(|p| p.ty.is(&["HTTPResponse"])) {
        return;
    }
    let Some(ret) = &f.ret else { return };
    if ret.is(&["Void", "()"]) {
        return;
    }
    if ret.is(&["HTTPResponseNoContent"]) {
        op.replies = vec![empty(204)];
        return;
    }
    let ret = ret.inside(&["HTTPResponseContent"]);
    // Gives a value that is written as JSON.
    let schema = sink.schema(ret, f.file);
    op.replies = vec![reply(200, JSON, schema)];
}

/// A Kitura route whose handler takes and gives values.
fn codable(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit) {
    let p = sink.p;
    let method = hit
        .route
        .methods
        .first()
        .map_or("", |m| m.as_str())
        .to_owned();
    let mut logins = logins(sink, &hit.guards, false);
    let mut values = Vec::new();
    for prm in f.params.iter().filter(|prm| !prm.ty.is(&["fn"])) {
        if typed_middleware(p, &prm.ty) {
            let scheme = scheme_of(p, &prm.ty.name);
            logins.push(scheme.map_or(Login::Unclear, |s| Login::Needs(vec![s])));
        } else {
            values.push(prm.ty.clone());
        }
    }
    let id = placeholders(&op.path)
        .pop()
        .filter(|_| op.path.ends_with("{id}"));
    let mut values = values.into_iter();
    if let (Some(id), true) = (id, matches!(&*method, "GET" | "PUT" | "PATCH" | "DELETE")) {
        if let Some(ty) = values.next() {
            let schema = sink.schema(&ty, f.file);
            add_param(&mut op.params, param(Place::Path, &id, schema, true));
        }
    }
    if let Some(ty) = values.next() {
        if matches!(&*method, "GET" | "DELETE") {
            let optional = ty.is(&["?"]);
            for mut one in sink
                .params_of(&ty, Place::Query, f.file)
                .unwrap_or_default()
            {
                one.required &= !optional;
                add_param(&mut op.params, one);
            }
        } else {
            let schema = sink.schema(&ty, f.file);
            add_body(&mut op.request, JSON, schema);
        }
    }
    op.auth = super::tokens::out::combine(logins);
    // `(Output?, RequestError?) -> Void`
    let done = f
        .params
        .last()
        .map(|p| p.ty.args.clone())
        .unwrap_or_default();
    let output = done
        .iter()
        .rev()
        .skip(1)
        .find(|t| t.find(&["RequestError"]).is_none());
    let code = if method == "POST" { 201 } else { 200 };
    match output {
        Some(ty) => {
            let schema = sink.schema(ty.inside(&["?"]), f.file);
            add_reply(&mut op.replies, reply(code, JSON, schema));
        }
        None => add_reply(&mut op.replies, empty(204)),
    }
    // What Kitura answers before the handler runs, and when it cannot write
    // the answer.
    let own: &[i64] = match &*method {
        "POST" | "PUT" | "PATCH" => &[415, 422, 500],
        _ if op.params.iter().any(|p| p.place == Place::Query) => &[400],
        _ => &[],
    };
    for code in own {
        add_reply(&mut op.replies, empty(*code));
    }
    let end = f
        .params
        .last()
        .map(|p| p.name().to_owned())
        .unwrap_or_default();
    walk_all(&f.body(), &mut |x| {
        let Some((None, name, _, args)) = called(x) else {
            return;
        };
        if name != end {
            return;
        }
        if let Some(code) = args.last().and_then(|a| error_of(&a.v)) {
            add_reply(&mut op.replies, empty(code));
        }
    });
    describe(op, f.doc.as_deref());
}

/// The status of `.notFound` or `RequestError(.conflict, body: x)`.
fn error_of(x: &X) -> Option<i64> {
    match &x.e {
        E::Dot(..) | E::Name(..) => super::tokens::out::status_code(&x.path()?),
        E::Call(_, args) => error_of(&args.first()?.v),
        _ => None,
    }
}

/// A dictionary of the program: file, line, keys and values.
type Table = (u32, u32, Vec<(X, X)>);

/// Perfect's servers described as nested dictionaries.
fn tables(sink: &mut Sink<'_>) {
    let p = sink.p;
    let mut rows: Vec<Table> = Vec::new();
    let mut look = |file: u32, x: &X| {
        crate::langs::tokens::syn::walk(x, &mut |x| {
            if let E::Map(pairs) = &x.e {
                rows.push((file, x.line, pairs.clone()));
            }
        });
    };
    let perfect = |file: u32| imported(p, file) == Some("perfect");
    for f in p.funcs.iter().filter(|f| perfect(f.file)) {
        f.body().iter().for_each(|x| look(f.file, x));
    }
    for (file, x) in p.top.iter().filter(|(file, _)| perfect(*file)) {
        look(*file, x);
    }
    let mut globals: Vec<_> = p
        .globals
        .values()
        .flatten()
        .filter(|g| perfect(g.file))
        .collect();
    globals.sort_by_key(|g| (g.file, Rc::clone(&g.name)));
    for g in globals {
        if let Some(x) = &g.value {
            look(g.file, x);
        }
    }
    for (file, line, pairs) in rows {
        let at = |key: &str| {
            pairs
                .iter()
                .find(|(k, _)| matches!(&k.e, E::Str(s) if &**s == key))
                .map(|(_, v)| Rc::clone(v))
        };
        let (Some(uri), Some(handler)) = (at("uri"), at("handler")) else {
            continue;
        };
        let locals = super::tokens::out::Locals {
            file,
            ..Default::default()
        };
        let Some(path) = super::tokens::out::text_of(p, &uri, &locals) else {
            sink.look(
                file,
                line,
                &super::tokens::value::source(&uri),
                "The path of this route is only known at run time.",
            );
            continue;
        };
        let mut methods: Vec<String> = Vec::new();
        for one in at("method").iter().chain(at("methods").iter()) {
            crate::langs::tokens::syn::walk(one, &mut |x| {
                if let E::Str(s) = &x.e {
                    methods.push(s.to_uppercase());
                }
            });
        }
        if methods.is_empty() {
            methods = vec!["GET".to_owned(), "POST".to_owned()];
        }
        let mut op = start(sink, "perfect", file, line, &path);
        let name = handler.path().unwrap_or_default();
        if name.ends_with("staticFiles") {
            op.summary = Some("Static files".to_owned());
            op.replies = vec![reply(200, ANY_FILE, binary())];
            sink.add(&op, &methods);
            continue;
        }
        let f = match &handler.e {
            E::Fun(f) => Some(Rc::clone(f)),
            _ => {
                let parts: Vec<Rc<str>> = name.split('.').map(Rc::from).collect();
                p.find(&parts, file).cloned()
            }
        };
        // The entry may name a function that makes the handler.
        let f = f.map(|f| made_by(&f).unwrap_or(f));
        match f {
            Some(f) => {
                op.handler = f.title();
                details(sink, &mut op, &f, "perfect", &methods, &[]);
            }
            None => unknown(&mut op),
        }
        sink.add(&op, &methods);
    }
}

/// The closure a function returns, when it takes no request itself.
fn made_by(f: &Rc<Func>) -> Option<Rc<Func>> {
    if f.params.iter().any(|p| p.ty.is(&["HTTPRequest"])) {
        return None;
    }
    let mut found = None;
    walk_all(&f.body(), &mut |x| {
        if let E::Return(Some(v)) = &x.e {
            if let E::Fun(f) = &v.e {
                found = Some(Rc::clone(f));
            }
        }
    });
    found
}
