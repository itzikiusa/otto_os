//! Dart: shelf_router, Dart Frog, Serverpod, Conduit, Alfred, Angel3, and any
//! other code with routes of a familiar shape.

mod angel;
mod body;
mod conduit;
mod frog;
mod host;
mod items;
mod schema;
mod serverpod;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use serde_json::{json, Value};

use self::body::DartBody;
use self::host::{imported, DartHost};
use self::schema::Dart;
use super::tokens::eval::{host_of, Hit, Interp};
use super::tokens::generic;
use super::tokens::out::{
    add_hints, add_param, binary, body, combine, demands, describe, empty, file_reply, param,
    placeholders, reply, template, text, unread, Login, Sink, Style, JSON, MULTIPART,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{Func, Program};
use super::tokens::value::{Rec, V};
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{object_schema, unknown_schema, Op, Place, Request};

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("package:shelf_router", "shelf_router"),
    ("package:dart_frog", "Dart Frog"),
    ("package:serverpod", "Serverpod"),
    ("package:conduit", "Conduit"),
    ("package:alfred", "Alfred"),
    ("package:angel3_framework", "Angel3"),
];

pub(crate) struct DartReader;

impl LanguageReader for DartReader {
    fn name(&self) -> &'static str {
        "Dart"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["dart"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut p = Program::default();
        let mut packages = Vec::new();
        let mut files: Vec<String> = repo
            .sources(&["dart"])
            .iter()
            .map(|r| r.to_string())
            .collect();
        files.retain(|rel| own(rel));
        for rel in repo.sources(&["yaml", "yml"]) {
            if let Some(dir) = rel.strip_suffix("pubspec.yaml") {
                let text = repo.text(rel).unwrap_or_default();
                if let Some(name) = package(&text) {
                    // A package named like a test has its main file all the same.
                    let main = format!("{dir}lib/{name}.dart");
                    if repo.contains(&main) && !files.contains(&main) {
                        files.push(main);
                    }
                    packages.push((name, dir.to_owned()));
                }
            }
            let model =
                rel.contains(".spy.") || rel.contains("/protocol/") || rel.contains("/models/");
            if model {
                if let Some(text) = repo.text(rel) {
                    items::add_model(&mut p, rel, &text);
                }
            }
        }
        for rel in &files {
            if let Some(text) = repo.text(rel) {
                items::add_file(&mut p, rel, &text);
            }
        }
        items::hand_on(&mut p, &packages);
        read_program(&p)
    }
}

/// The name a package gives itself.
fn package(pubspec: &str) -> Option<String> {
    let name = pubspec.lines().find_map(|l| l.strip_prefix("name:"))?;
    let name = name.split('#').next()?.trim();
    Some(name.trim_matches(['"', '\'']).to_owned())
}

/// Whether a file is written by hand, or generated code that says something new.
fn own(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let made = [
        ".g.dart",
        ".freezed.dart",
        ".mocks.dart",
        ".gr.dart",
        "_test.dart",
    ];
    !made.iter().any(|end| name.ends_with(end))
        && !rel
            .split('/')
            .any(|d| matches!(d, ".dart_tool" | "build" | "test" | ".pub-cache"))
}

pub(crate) fn read_program(p: &Program) -> Found {
    let host = DartHost::new(p);
    let mut sink = Sink::new(p, &Dart);
    let mut it = Interp::new(p, &host);
    it.run();
    for mut hit in it.hits() {
        operation(&mut sink, &mut hit);
    }
    sink.looks_of(&it);
    let uses = |package: &str| (0..p.files.len()).any(|f| p.uses(f as u32, &[package]));
    if uses("package:dart_frog") {
        pages(&mut sink);
    }
    serverpod::endpoints(&mut sink);
    for raw in generic::find(p, &|file| imported(p, file).is_some()) {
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
        types: false,
    };
    let (path, hints) = if fw == "angel3" {
        template(&typed(path), style)
    } else {
        template(path, style)
    };
    let mut op = Op {
        path,
        file: sink.p.rel(file).to_owned(),
        line,
        framework: fw.to_owned(),
        ..Op::default()
    };
    // Conduit hands these on as text.
    if fw != "conduit" {
        add_hints(&mut op, &hints);
    } else {
        op.patterns = demands(&hints);
    }
    op
}

/// Angel writes the type before the name: `int:id`.
fn typed(path: &str) -> String {
    let turn = |part: &str| match part.split_once(':') {
        Some((of @ ("int" | "double" | "num" | "date"), name)) => format!(":{name}:{of}"),
        _ => part.to_owned(),
    };
    path.split('/').map(turn).collect::<Vec<_>>().join("/")
}

fn unknown(op: &mut Op) {
    op.request = Request::Unknown;
    op.replies = vec![unread(None)];
}

fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    fw: &str,
    methods: &[String],
    logins: Vec<Login>,
) {
    let body = DartBody::new(op, f);
    if body.uploads {
        // Files that are not asked for by name.
        let listed = matches!(fw, "angel3");
        if listed {
            let any = serde_json::json!({"type": "object", "additionalProperties": binary()});
            super::tokens::out::add_body(&mut op.request, MULTIPART, any);
        }
    }
    let mut s = Scan::new(sink, &body, fw, methods, f);
    s.run(f);
    let mut taken = s.out;
    // Reading the header by hand says less than a guard does.
    if logins.iter().any(|l| matches!(l, Login::Needs(_))) {
        taken.logins.clear();
    }
    if let Request::Bodies { bodies, .. } = &op.request {
        for b in bodies {
            super::tokens::out::add_body(&mut taken.request, &b.mime, b.schema.clone());
        }
    }
    fill(op, taken, logins);
    if op.replies.is_empty() {
        op.replies.push(if matches!(fw, "alfred" | "angel3") {
            empty(200)
        } else {
            unread(None)
        });
    }
    describe(op, f.doc.as_deref());
}

/// The methods of a route that takes any: a WebSocket is opened with GET.
fn methods_for(op: &Op, methods: &[String]) -> Vec<String> {
    let socket = !op.replies.is_empty() && op.replies.iter().all(|r| r.status == Some(101));
    if methods.is_empty() && socket {
        return vec!["GET".to_owned()];
    }
    methods.to_vec()
}

fn pages(sink: &mut Sink<'_>) {
    for page in frog::pages(sink) {
        let mut op = start(sink, "dart_frog", page.f.file, page.f.line, &page.path);
        op.handler = page.f.name.to_string();
        by_order(sink, &mut op, &page.f);
        let any = [String::new()];
        let methods: &[String] = if page.methods.is_empty() {
            &any
        } else {
            &page.methods
        };
        for method in methods {
            let mut op = op.clone();
            let only: Vec<String> = Some(method.clone())
                .filter(|m| !m.is_empty())
                .into_iter()
                .collect();
            details(
                sink,
                &mut op,
                &page.f,
                "dart_frog",
                &only,
                page.logins.clone(),
            );
            let only = methods_for(&op, &only);
            sink.add(&op, &only);
        }
    }
}

/// The parameters of the path as the handler takes them after the request.
fn by_order(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>) {
    let names = placeholders(&op.path);
    for (name, prm) in names.iter().zip(f.params.iter().skip(1)) {
        if !prm.ty.name.is_empty() {
            let schema = sink.schema(&prm.ty, f.file);
            add_param(&mut op.params, param(Place::Path, name, schema, true));
        }
    }
}

fn operation(sink: &mut Sink<'_>, hit: &mut Hit) {
    let host = host_of(&mut hit.guards);
    let hit = &*hit;
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let route = &hit.route;
    if route.extra.rec("links").is_some() {
        conduit::operations(sink, hit, &whole);
        return;
    }
    let mut op = start(sink, hit.fw, route.file, route.line, &whole);
    op.host = host;
    if hit.loose {
        op.notes.push(
            "It was not seen where this router is served, so a prefix may be missing.".to_owned(),
        );
    }
    let logins: Vec<Login> = hit.guards.iter().map(|g| sink.login(g)).collect();
    let mut methods = route.methods.clone();
    // An object with a `call` method is a handler too.
    let func = match &route.handler {
        V::Fun(f, _) => Some(Rc::clone(f)),
        V::Obj(o) => sink.p.method(&o.ty, "call").cloned(),
        _ => None,
    };
    match (&func, &route.handler) {
        (Some(f), _) => {
            op.handler = f.title();
            if matches!(hit.fw, "shelf_router" | "dart_frog") {
                by_order(sink, &mut op, f);
            }
            details(sink, &mut op, f, hit.fw, &route.methods, logins);
            if hit.fw == "angel3" {
                injected(sink, &mut op, f);
            }
            methods = methods_for(&op, &methods);
            // Alfred's own handler for CORS answers these before the route does.
            let cors = hit.fw == "alfred"
                && hit
                    .guards
                    .iter()
                    .any(|g| &*g.name == "cors" && g.v.fun().is_none());
            if cors && methods == ["OPTIONS"] {
                op.request = Request::None;
                op.replies = vec![empty(200)];
            }
        }
        (None, V::Rec(r)) if r.tag == "library" => {
            op.auth = combine(logins);
            let name = r.get("name").text().unwrap_or_default();
            if name == "webSocketHandler" {
                op.replies = vec![empty(101)];
                op.notes.push("A WebSocket.".to_owned());
                if methods.is_empty() {
                    methods.push("GET".to_owned());
                }
            } else if name == "fromShelfHandler" {
                unknown(&mut op);
            } else {
                op.summary = Some("Static files".to_owned());
                op.replies = vec![file_reply(None)];
                methods = vec!["GET".to_owned()];
            }
        }
        _ => {
            op.auth = combine(logins);
            unknown(&mut op);
        }
    }
    if let Some(r) = route.extra.rec("service") {
        action(sink, &mut op, r, func.as_ref());
    }
    sink.add(&op, &methods);
}

/// Parameters of an Angel handler that are filled in by their names.
fn injected(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>) {
    let names = placeholders(&op.path);
    for prm in f
        .params
        .iter()
        .filter(|p| names.iter().any(|n| n == p.name()))
    {
        let schema = sink.schema(&prm.ty, f.file);
        add_param(&mut op.params, param(Place::Path, prm.name(), schema, true));
    }
    for prm in &f.params {
        let Some(a) = prm.attrs.first() else { continue };
        let (place, name) = match a.last() {
            "Query" => (Place::Query, prm.name()),
            "Header" => (Place::Header, prm.name()),
            "CookieValue" => (Place::Cookie, prm.name()),
            _ => continue,
        };
        let name = a
            .args
            .iter()
            .find_map(|t| t.text())
            .unwrap_or(name)
            .to_owned();
        let schema = sink.schema(&prm.ty, f.file);
        let required = !prm.named && !prm.ty.is(&["?"]);
        add_param(&mut op.params, param(place, &name, schema, required));
    }
}

/// What a service of a library gives: maps, and those kept in memory say when
/// they were made.
fn entry(name: &str, word: &str) -> Value {
    let one = if name.ends_with("MapService") {
        let word = || text();
        let props = ["id", "created_at", "updated_at"].map(|n| (n.to_owned(), word()));
        let mut one = object_schema(props.to_vec(), vec!["id".to_owned()]);
        one["additionalProperties"] = json!({});
        one
    } else {
        json!({"type": "object"})
    };
    if word == "index" {
        json!({"type": "array", "items": one})
    } else {
        one
    }
}

/// What a service of Angel always does for one of its actions.
fn action(sink: &mut Sink<'_>, op: &mut Op, r: &Rec, f: Option<&Rc<Func>>) {
    let word = r.get("action").text().unwrap_or_default();
    let name = r.get("name").text().unwrap_or_default();
    op.handler = format!("{name}.{word}");
    let given = f.and_then(|f| Some((f.ret.clone()?, f.file)));
    let answer = match given {
        Some((ty, file)) => sink.schema(&ty, file),
        None => entry(&name, &word),
    };
    let status = if word == "create" { 201 } else { 200 };
    op.replies = vec![reply(status, JSON, answer)];
    op.request = if matches!(word.as_str(), "create" | "modify" | "update") {
        let data = f.and_then(|f| {
            let prm = f.params.iter().find(|p| p.name() == "data")?;
            Some((prm.ty.clone(), f.file))
        });
        let schema = data.map_or_else(unknown_schema, |(ty, file)| sink.schema(&ty, file));
        body(JSON, schema)
    } else {
        Request::None
    };
}
