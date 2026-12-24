//! C and C++: Drogon, Crow, oat++, Pistache, cpp-httplib, RESTinio, cpprestsdk,
//! POCO, userver, Lithium, and any other code with routes of a familiar shape.

mod body;
mod decls;
mod host;
mod items;
mod schema;
mod shapes;
mod table;
#[cfg(test)]
mod tests;
mod userver;

use std::rc::Rc;

use serde_json::json;

use self::body::{carries, CppBody};
use self::host::CppHost;
use self::schema::Cpp;
use super::tokens::eval::{join, Hit, Interp};
use super::tokens::generic;
use super::tokens::lex::{split, Dialect, Tok};
use super::tokens::out::{
    add_hints, add_param, add_reply, combine, describe, empty, file_reply, param, placeholders,
    reply, status_code, template, text, unread, Login, Sink, Style, FORM, JSON, TEXT,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{walk_all, Func, Kind, Prm, Program, Ty, E, X};
use super::tokens::types::ty;
use super::tokens::value::{Rec, V};
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{self, Auth, Op, Place, Request};

const EXTENSIONS: &[&str] = &[
    "cpp", "cc", "cxx", "c++", "hpp", "hh", "hxx", "h", "ipp", "inl", "c",
];

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("crow", "Crow"),
    ("drogon", "Drogon"),
    ("oatpp", "oat++"),
    ("Pistache", "Pistache"),
    ("restinio", "RESTinio"),
    ("http_listener", "C++ REST SDK"),
    ("HTTPRequestHandlerFactory", "POCO"),
    ("userver", "userver"),
    ("http_api", "Lithium"),
    ("restbed", "Restbed"),
    ("mg_http_listen", "Mongoose"),
    ("evhttp_new", "libevent"),
    ("MHD_start_daemon", "libmicrohttpd"),
    ("uWS", "uWebSockets"),
];

pub(crate) struct CppReader;

impl LanguageReader for CppReader {
    fn name(&self) -> &'static str {
        "C, C++"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(EXTENSIONS).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut p = Program::default();
        for rel in repo.sources(EXTENSIONS) {
            if own(rel) {
                if let Some(text) = repo.text(rel) {
                    items::add_file(&mut p, rel, &text);
                }
            }
        }
        let mut yaml = repo.sources(&["yaml", "yml"]);
        yaml.extend(
            repo.paths()
                .filter(|r| r.ends_with(".yaml.in") || r.ends_with(".yml.in")),
        );
        let configs = userver::configs(&yaml, &|rel| repo.text(rel));
        read_program(&p, &configs)
    }
}

/// Whether a file belongs to the project rather than to a library kept in it.
fn own(rel: &str) -> bool {
    let library = [
        "third_party",
        "thirdparty",
        "3rdparty",
        "external",
        "extern",
        "deps",
        "_deps",
    ];
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let single = [
        "httplib.h",
        "crow_all.h",
        "json.hpp",
        "mongoose.c",
        "mongoose.h",
        "sqlite3.c",
    ];
    !rel.split('/')
        .any(|d| library.contains(&d) || d.starts_with("cmake-build"))
        && !single.contains(&name)
}

/// The text of neighbouring literals and named constants.
pub(super) fn text_tokens(p: &Program, file: u32, toks: &[Tok]) -> Option<String> {
    let mut out = String::new();
    for t in toks {
        if let Some(s) = t.text() {
            out.push_str(s);
        } else if let Some(name) = t.id() {
            match p.global(None, name, file)?.value.as_ref().map(|v| &v.e) {
                Some(E::Str(s)) => out.push_str(s),
                _ => return None,
            }
        } else if !(t.is("+") || t.is("::")) {
            return None;
        }
    }
    (!toks.is_empty()).then_some(out)
}

pub(crate) fn read_program(p: &Program, configs: &[userver::Config]) -> Found {
    let host = CppHost::default();
    let mut sink = Sink::new(p, &Cpp);
    let mut it = Interp::new(p, &host);
    it.run();
    decls::drogon(&mut it, &host);
    decls::controllers(&mut it, &host);
    decls::poco(&mut it, &host);
    let hits = it.hits();
    let mut handlers: Vec<*const Func> = Vec::new();
    for hit in &hits {
        handlers.extend(hit.route.handler.fun().map(Rc::as_ptr));
        operation(&mut sink, hit);
    }
    sink.looks_of(&it);
    userver::read(&mut sink, configs);
    let known = |file: u32| {
        p.uses(
            file,
            &[
                "crow",
                "drogon",
                "oatpp",
                "Pistache",
                "httplib",
                "restinio",
                "http_listener",
                "Poco",
                "userver",
                "li",
                "curl_easy_init",
            ],
        )
    };
    let skip = |f: &Func| known(f.file) || handlers.contains(&std::ptr::from_ref(f));
    for f in decls::compared(p, &skip) {
        parts(&mut sink, &f, "", "generic", &[]);
    }
    for raw in generic::find(p, &known) {
        let mut op = start(&sink, "generic", raw.file, raw.line, &raw.path);
        op.handler.clone_from(&raw.name);
        match &raw.handler {
            Some(f) => details(&mut sink, &mut op, f, "generic", &raw.methods, Vec::new()),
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
        types: fw == "crow",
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

/// The methods a handler tells apart itself.
fn tested(f: &Func) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    walk_all(&f.body(), &mut |x| {
        if let E::Branch(_, arms) = &x.e {
            for m in arms.iter().flat_map(|a| body::arm_methods(&a.pat)) {
                if !out.contains(&m) {
                    out.push(m);
                }
            }
        }
    });
    out
}

/// The paths a handler compares itself, as operations of their own.
fn parts(sink: &mut Sink<'_>, f: &Rc<Func>, prefix: &str, fw: &str, methods: &[String]) -> bool {
    let all = decls::parts(sink.p, f, fw != "generic");
    let found = !all.is_empty();
    for part in all {
        if let Some(open) = &part.open {
            let text = format!("{prefix}<{open}> ({})", f.title());
            sink.look(f.file, part.line, &text, decls::RUN_TIME);
        }
        for path in &part.paths {
            let whole = join(prefix, path);
            if part.prefix {
                sink.look(
                    f.file,
                    part.line,
                    &format!("{whole}.."),
                    "Only the start of the path is compared here.",
                );
                continue;
            }
            let mut own = Func::new(Dialect::Cpp, f.file, part.line, &f.name);
            own.owner.clone_from(&f.owner);
            own.params.clone_from(&f.params);
            own.src = Rc::clone(&f.src);
            own.set_body(part.body.to_vec());
            let own = Rc::new(own);
            let methods = if part.methods.is_empty() {
                methods
            } else {
                &part.methods
            };
            let mut op = start(sink, fw, f.file, part.line, &whole);
            op.handler = f.title();
            details(sink, &mut op, &own, fw, methods, Vec::new());
            sink.add(&op, methods);
        }
    }
    found
}

fn operation(sink: &mut Sink<'_>, hit: &Hit) {
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let route = &hit.route;
    let func = route.handler.fun();
    if let (Some(f), true) = (func, matches!(hit.fw, "cpprestsdk")) {
        if parts(sink, f, &whole, hit.fw, &route.methods) {
            return;
        }
        if split_path(sink, f, &whole, hit) {
            return;
        }
        if mentions(&f.src, &["split_path", "relative_uri"]) {
            sink.look(
                f.file,
                f.line,
                &format!("{} {whole}/..", f.title()),
                "The handler takes the rest of the path apart itself.",
            );
        }
    }
    // A listener is often given a function for every method there is.
    if hit.fw == "cpprestsdk" && func.is_some_and(|f| table::only_refuses(f)) {
        return;
    }
    let marks = marks(&whole, hit.fw, func.map(|f| &**f));
    let mut op = start(sink, hit.fw, route.file, route.line, &marks.path);
    if hit.loose {
        op.notes.push(
            "It was not seen where this router is served, so a prefix may be missing.".to_owned(),
        );
    }
    let title = route.extra.as_str().unwrap_or("").to_owned();
    if title == "socket" {
        op.handler = func.map(|f| f.title()).unwrap_or_default();
        op.replies = vec![empty(101)];
        op.auth = sink.auth(&hit.guards, Vec::new());
        op.notes.push("A WebSocket.".to_owned());
        sink.add(&op, &route.methods);
        return;
    }
    let Some(f) = func else {
        library(sink, &mut op, &title, hit);
        sink.add(&op, &route.methods);
        return;
    };
    let logins: Vec<Login> = hit.guards.iter().map(|g| sink.login(g)).collect();
    let tested = if route.methods.len() == 1 {
        Vec::new()
    } else {
        tested(f)
    };
    let split = hit.fw == "drogon" && route.methods.len() > 1;
    let each: Vec<Vec<String>> = if tested.is_empty() && !split {
        vec![route.methods.clone()]
    } else {
        // Each of the methods of the route is served, tested or not.
        let all = if route.methods.is_empty() {
            tested
        } else {
            route.methods.clone()
        };
        all.into_iter().map(|m| vec![m]).collect()
    };
    for methods in each {
        let mut op = op.clone();
        op.handler = if f.name.is_empty() {
            title.clone()
        } else {
            f.title()
        };
        inputs(sink, &mut op, f, hit, &marks);
        let stated = op.clone();
        details(sink, &mut op, f, hit.fw, &methods, logins.clone());
        let declared = stated.params.clone();
        after(sink, &mut op, stated, f, hit);
        if hit.fw == "drogon" && matches!(&methods[..], [m] if m == "OPTIONS") {
            // Drogon answers these itself; the handler is not asked.
            op.request = Request::None;
            op.params = declared;
            op.replies = vec![reply(200, TEXT, text())];
        }
        sink.add(&op, &methods);
    }
}

/// The operations of a handler that splits the path itself.
fn split_path(sink: &mut Sink<'_>, f: &Rc<Func>, whole: &str, hit: &Hit) -> bool {
    let route = &hit.route;
    let mut all: Vec<(String, Op)> = Vec::new();
    let answers = |body: &[X]| {
        let mut hit = false;
        walk_all(body, &mut |x| {
            hit |= matches!(&x.e, E::Dot(Some(_), name, _) if &**name == "reply");
        });
        hit
    };
    let own = answers(&f.body());
    for shape in shapes::shapes(sink.p, f) {
        // The request stays without an answer.
        if own && !answers(&shape.body) {
            continue;
        }
        let mut own = Func::new(Dialect::Cpp, f.file, f.line, &f.name);
        own.owner.clone_from(&f.owner);
        own.params.clone_from(&f.params);
        own.src = Rc::clone(&f.src);
        // Nothing that sets it apart from the forms before it.
        let what = format!("{:?}", shape.body);
        if all.iter().any(|(w, _)| *w == what) {
            continue;
        }
        own.set_body(shape.body);
        let mut path = format!("{}{}", whole.trim_end_matches('/'), shape.path);
        if path.is_empty() {
            path.push('/');
        }
        let mut op = start(sink, hit.fw, route.file, route.line, &path);
        op.handler = f.title();
        details(
            sink,
            &mut op,
            &Rc::new(own),
            hit.fw,
            &route.methods,
            Vec::new(),
        );
        // The handler says itself that there is nothing at such a path.
        if op
            .replies
            .iter()
            .all(|r| r.status.is_some_and(|s| s >= 400))
        {
            continue;
        }
        all.push((what, op));
    }
    for (_, op) in &all {
        sink.add(op, &route.methods);
    }
    !all.is_empty()
}

fn mentions(toks: &[Tok], words: &[&str]) -> bool {
    toks.iter()
        .any(|t| t.id().is_some_and(|id| words.contains(&id)) || mentions(t.kids(), words))
}

/// Routes whose code is in the framework itself.
fn library(sink: &mut Sink<'_>, op: &mut Op, title: &str, hit: &Hit) {
    op.handler = title.to_owned();
    let id = || {
        model::object_schema(
            vec![("id".to_owned(), json!({"type": "integer"}))],
            vec!["id".to_owned()],
        )
    };
    match title {
        "Files" => {
            op.handler = String::new();
            op.summary = Some("Static files".to_owned());
            op.replies = vec![file_reply(None)];
        }
        "preflight" => {
            op.handler = String::new();
            op.replies = vec![empty(204)];
        }
        "crud.find_by_id" => {
            op.request = super::tokens::out::body(FORM, id());
            op.replies = vec![
                reply(200, JSON, model::unknown_schema()),
                reply(404, TEXT, text()),
            ];
        }
        "crud.create" => {
            op.request = super::tokens::out::body(FORM, model::unknown_schema());
            op.replies = vec![reply(200, JSON, id())];
        }
        "crud.update" | "crud.remove" => {
            op.request = super::tokens::out::body(FORM, model::unknown_schema());
            op.replies = vec![empty(200)];
        }
        "session.login" => {
            op.request = super::tokens::out::body(FORM, model::unknown_schema());
            op.replies = vec![empty(200), reply(401, TEXT, text())];
        }
        "session.logout" => op.replies = vec![empty(200)],
        "session.signup" => {
            op.request = Request::Unknown;
            op.replies = vec![empty(200), reply(400, TEXT, text())];
        }
        _ => {
            unknown(op);
            op.auth = Auth::Unknown;
            return;
        }
    }
    op.auth = sink.auth(&hit.guards, Vec::new());
}

/// How the parameters of a handler and the parts of its path belong together.
#[derive(Default)]
struct Marks {
    path: String,
    /// Index of a parameter of the function, the place and the name.
    given: Vec<(usize, Place, String)>,
}

/// Parameters of a handler that are values, not the request or a callback.
fn data(f: &Func) -> Vec<&Prm> {
    let from = f
        .params
        .iter()
        .rposition(|p| {
            carries(&p.ty)
                || p.ty.is(&["function", "fn"])
                || (p.ty.is(&["auto"]) && p.name() == "req")
        })
        .map_or(0, |i| i + 1);
    f.params[from..].iter().collect()
}

fn marks(path: &str, fw: &str, f: Option<&Func>) -> Marks {
    let mut out = Marks {
        path: path.to_owned(),
        given: Vec::new(),
    };
    let data = f.map(data).unwrap_or_default();
    let name_of = |i: usize| data.get(i).map(|p| p.name()).filter(|n| !n.is_empty());
    match fw {
        "drogon" => {
            let (route, query) = path.split_once('?').unwrap_or((path, ""));
            let mut n = 0;
            let mut whole = String::new();
            let mut rest = route;
            while let Some(at) = rest.find('{') {
                let end = rest[at..].find('}').map_or(rest.len(), |e| at + e + 1);
                let inner = rest[at..end].trim_matches(['{', '}']);
                let (index, label) = position(inner, n);
                n += 1;
                let name = label
                    .or_else(|| name_of(index).map(str::to_owned))
                    .unwrap_or_else(|| format!("param{}", index + 1));
                whole.push_str(&rest[..at]);
                whole.push_str(&format!("{{{name}}}"));
                out.given.push((index, Place::Path, name));
                rest = &rest[end..];
            }
            whole.push_str(rest);
            out.path = whole;
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                let (index, _) = position(value.trim_matches(['{', '}']), n);
                n += 1;
                out.given.push((index, Place::Query, key.to_owned()));
            }
        }
        "crow" | "restinio" => {
            let style = Style {
                colon: true,
                types: fw == "crow",
            };
            let (whole, _) = template(path, style);
            let names = placeholders(&whole);
            let unnamed: Vec<&String> = names
                .iter()
                .filter(|n| {
                    n.strip_prefix("param")
                        .is_some_and(|r| r.parse::<u32>().is_ok())
                })
                .collect();
            for (i, old) in unnamed.into_iter().enumerate() {
                let named = name_of(i);
                out.path = rename(&out.path, old, named.unwrap_or(old));
                if let Some(new) = named {
                    out.given.push((i, Place::Path, new.to_owned()));
                }
            }
        }
        _ => {}
    }
    out
}

/// `{1}`, `{1:name}`, `{name}` and `{}`: which value it is, and its name.
fn position(inner: &str, nth: usize) -> (usize, Option<String>) {
    let (number, name) = inner.split_once(':').unwrap_or((inner, ""));
    match number.trim().parse::<usize>() {
        Ok(n) if n > 0 => (n - 1, Some(name.to_owned()).filter(|n| !n.is_empty())),
        _ => (nth, Some(inner.to_owned()).filter(|n| !n.is_empty())),
    }
}

/// Give the first unnamed part of a path its name.
fn rename(path: &str, old: &str, new: &str) -> String {
    let braced = format!("{{{old}");
    if path.contains(&braced) {
        return path.replacen(&braced, &format!("{{{new}"), 1);
    }
    // `<int>` becomes `{name:int}`.
    let found = path
        .find('<')
        .and_then(|at| Some((at, at + path[at..].find('>')?)));
    match found {
        Some((at, end)) => format!(
            "{}{{{new}:{}}}{}",
            &path[..at],
            &path[at + 1..end],
            &path[end + 1..]
        ),
        None => path.to_owned(),
    }
}

/// What the parameters of the function itself say.
fn inputs(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit, marks: &Marks) {
    let data = data(f);
    let p = sink.p;
    for (i, place, name) in &marks.given {
        let Some(prm) = data.get(*i).filter(|p| !p.ty.name.is_empty()) else {
            if *place == Place::Query {
                add_param(&mut op.params, param(*place, name, text(), false));
            }
            continue;
        };
        let schema = if prm.ty.is(&["auto"]) {
            text()
        } else {
            sink.schema(&prm.ty, f.file)
        };
        let known = op
            .params
            .iter()
            .any(|q| q.place == *place && q.name == *name);
        if !known || !model::is_unknown_schema(&schema) {
            add_param(
                &mut op.params,
                param(*place, name, schema, *place == Place::Path),
            );
        }
    }
    match hit.fw {
        "drogon" => {
            // The rest is made from the request by the program itself.
            let more = data
                .iter()
                .enumerate()
                .filter(|(i, _)| !marks.given.iter().any(|(k, ..)| k == i))
                .map(|(_, p)| &p.ty);
            let first = f.params.first().map(|p| &p.ty).filter(|t| {
                f.params.len() > 1 && !carries(t) && f.params[1].ty.is(&["function", "fn"])
            });
            // Only a type of the program can be made from a whole request.
            let more: Vec<Ty> = first
                .into_iter()
                .chain(more)
                .filter(|t| {
                    p.decl(&t.name, f.file)
                        .is_some_and(|d| d.kind == Kind::Struct)
                })
                .cloned()
                .collect();
            for ty in more {
                let schema = sink.schema(&ty, f.file);
                super::tokens::out::add_body(&mut op.request, JSON, schema);
            }
        }
        "oat++" => {
            // The arguments say so when a login is needed.
            op.auth = Auth::None;
            endpoint(sink, op, f, hit);
        }
        "restinio" => {
            if let V::Rec(r) = &hit.route.extra {
                let names = placeholders(&op.path);
                for (name, of) in names.iter().zip(r.get("types").items()) {
                    let of = of.last().unwrap_or("string").to_owned();
                    let schema = sink.schema(&Ty::new(&of, Vec::new()), f.file);
                    add_param(&mut op.params, param(Place::Path, name, schema, true));
                }
            }
        }
        _ => {}
    }
}

/// The arguments of an oat++ `ENDPOINT`.
fn endpoint(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit) {
    let p = sink.p;
    let named = hit.route.extra.as_str().unwrap_or(&f.name).to_owned();
    // The body of an asynchronous one is in a class of its own.
    let declared = p
        .named(&named)
        .find(|g| {
            g.attr(&["ENDPOINT", "ENDPOINT_ASYNC"]).is_some()
                && g.file == hit.route.file
                && g.line == hit.route.line
        })
        .cloned();
    let Some(declared) = declared else { return };
    op.handler = declared.title();
    op.operation_id = Some(named.clone());
    let args = declared.attrs[0].args.clone();
    for part in split(&args, ",").into_iter().skip(3) {
        let kind = part.first().and_then(Tok::id);
        let (Some(kind), Some(g)) = (kind, part.get(1).filter(|g| g.group("("))) else {
            continue;
        };
        let inner = split(g.kids(), ",");
        let of = inner
            .first()
            .map(|t| ty(Dialect::Cpp, t))
            .unwrap_or_default();
        let name = inner.get(1).and_then(|t| t.first()?.id()).unwrap_or("");
        let shown = inner.get(2).and_then(|t| t.first()?.text()).unwrap_or(name);
        let place = match kind {
            "PATH" => Place::Path,
            "QUERY" => Place::Query,
            "HEADER" => Place::Header,
            "BODY_DTO" => {
                let schema = sink.schema(&of, f.file);
                super::tokens::out::add_body(&mut op.request, JSON, schema);
                continue;
            }
            "BODY_STRING" => {
                // The framework's own description says JSON.
                super::tokens::out::add_body(&mut op.request, JSON, text());
                continue;
            }
            "AUTHORIZATION" => {
                let class = of.inside(&["shared_ptr"]).name.clone();
                let owner = declared.owner.as_deref().unwrap_or("");
                let ctor = p.method(owner, owner).map(|c| Rc::clone(&c.src));
                let src: Vec<&[Tok]> = ctor.iter().map(|s| &**s).collect();
                let login = match sink.login_in(&class, &[]) {
                    Login::Unclear => sink.login_in(&class, &src),
                    known => known,
                };
                // Kept apart from what the body says.
                op.auth = combine(vec![login]);
                continue;
            }
            _ => continue,
        };
        let schema = sink.schema(&of, f.file);
        add_param(&mut op.params, param(place, shown, schema, inner.len() < 4));
    }
}

fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    fw: &str,
    methods: &[String],
    logins: Vec<Login>,
) {
    let body = CppBody {
        names: placeholders(&op.path),
        ..CppBody::default()
    };
    let mut s = Scan::new(sink, &body, fw, methods, f);
    s.run(f);
    if fw == "oat++" && &*f.name == "act" {
        // The other steps of an asynchronous endpoint.
        let owner = f.owner.clone().unwrap_or_else(|| Rc::from(""));
        let more: Vec<Rc<Func>> = s.sink.p.methods(&owner).cloned().collect();
        for g in more.iter().filter(|g| !Rc::ptr_eq(g, f)) {
            s.also(g);
        }
    }
    let taken = s.out;
    fill(op, taken, logins);
    if op.replies.is_empty() {
        op.replies.push(match fw {
            // The handler ends without having set anything.
            "cpp-httplib" | "lithium" | "crow" => empty(200),
            _ => unread(None),
        });
    }
    describe(op, f.doc.as_deref());
}

/// Put back what the declaration said and the body does not know.
fn after(sink: &mut Sink<'_>, op: &mut Op, stated: Op, f: &Rc<Func>, hit: &Hit) {
    if let Request::Bodies { bodies, .. } = &stated.request {
        for b in bodies {
            super::tokens::out::add_body(&mut op.request, &b.mime, b.schema.clone());
        }
    }
    if hit.fw == "oat++" && matches!(op.auth, Auth::None) {
        op.auth = stated.auth;
    }
    match (hit.fw, &hit.route.extra) {
        ("pistache", V::Rec(r)) => described(sink, op, r),
        ("oat++", _) => info(sink, op, f, hit),
        _ => {}
    }
}

/// What Pistache's description of a route adds.
fn described(sink: &mut Sink<'_>, op: &mut Op, r: &Rec) {
    if let Some(summary) = r.get("summary").text() {
        op.summary = Some(summary);
    }
    for p in r.get("parameters").items() {
        let V::List(p) = p else { continue };
        let name = p.first().and_then(V::text).unwrap_or_default();
        let ty = match p.get(1).and_then(V::as_str) {
            Some("Int" | "Int64" | "Integer") => "long",
            Some("Double" | "Float") => "double",
            Some("Bool" | "Boolean") => "bool",
            _ => "string",
        };
        let schema = sink.schema(&Ty::new(ty, Vec::new()), 0);
        let place = if placeholders(&op.path).contains(&name) {
            Place::Path
        } else {
            Place::Query
        };
        add_param(
            &mut op.params,
            param(place, &name, schema, place == Place::Path),
        );
    }
    let known: Vec<i64> = r
        .get("responses")
        .items()
        .iter()
        .filter_map(|v| match v.items().first() {
            Some(V::Num(n)) => Some(*n),
            _ => None,
        })
        .collect();
    if !known.is_empty() {
        op.replies.retain(|r| r.status.is_some());
    }
    for code in known {
        if !op.replies.iter().any(|r| r.status == Some(code)) {
            add_reply(&mut op.replies, unread(Some(code)));
        }
    }
}

/// `ENDPOINT_INFO`: the description of an oat++ endpoint.
fn info(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit) {
    let p = sink.p;
    let named = hit.route.extra.as_str().unwrap_or(&f.name).to_owned();
    let infos: Vec<Rc<Func>> = p
        .named(&named)
        .filter(|g| g.attr(&["ENDPOINT_INFO"]).is_some() && g.file == hit.route.file)
        .cloned()
        .collect();
    for g in infos {
        walk_all(&g.body(), &mut |x| match &x.e {
            E::Assign(to, v) => {
                let E::Dot(_, field, _) = &to.e else { return };
                match (&**field, &v.e) {
                    ("summary", E::Str(s)) => op.summary = Some(s.to_string()),
                    ("description", E::Str(s))
                        if to.path().is_some_and(|p| p == "info.description") =>
                    {
                        op.description = Some(s.to_string());
                    }
                    _ => {}
                }
            }
            E::Call(callee, args) => {
                let E::Dot(_, name, gens) = &callee.e else {
                    return;
                };
                let text_at = |i: usize| match args.get(i).map(|a| &a.v.e) {
                    Some(E::Str(s)) => Some(s.to_string()),
                    _ => None,
                };
                match &**name {
                    "addTag" => op.tags.extend(text_at(0)),
                    "addConsumes" => {
                        if let (Some(ty), Some(mime)) = (gens.first(), text_at(0)) {
                            let schema = sink.schema(ty, g.file);
                            super::tokens::out::add_body(&mut op.request, &mime, schema);
                        }
                    }
                    "addResponse" => {
                        let code = args
                            .first()
                            .and_then(|a| a.v.path())
                            .and_then(|p| status_code(&p));
                        let Some(code) = code else { return };
                        let new = match gens.first() {
                            Some(ty) => {
                                let schema = sink.schema(ty, g.file);
                                let mime = text_at(1).unwrap_or_else(|| JSON.to_owned());
                                reply(code, &mime, schema)
                            }
                            None => empty(code),
                        };
                        // The description goes before what the body showed.
                        op.replies
                            .retain(|r| r.status != Some(code) && r.status.is_some());
                        op.replies.push(new);
                    }
                    "addSecurityRequirement" if matches!(op.auth, Auth::None) => {
                        let how = text_at(0).unwrap_or_default();
                        op.auth = combine(vec![sink.login_in(&how, &[])]);
                    }
                    _ => {}
                }
            }
            _ => {}
        });
    }
}
