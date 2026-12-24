//! Ruby: Rails, Sinatra, Grape, and any other code with routes of a familiar
//! shape.

mod body;
mod grape;
mod hooks;
mod lex;
mod parse;
mod rails;
mod routes;
mod schema;
mod sinatra;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use serde_json::Value;

use self::body::RubyBody;
use self::grape::{Grape, APIS};
use self::parse::{ask, block_of, composed, labelled, plain, Ruby};
use self::rails::{attach, Rails};
use self::routes::{under, Mount, Route, Routes, Unread};
pub(crate) use self::schema::plural;
use self::schema::RubyLang;
use self::sinatra::{App, APPS};
use super::tokens::generic;
use super::tokens::out::{
    add_hints, add_param, combine, describe, empty, placeholders, reply, settle, template, text,
    unread, Login, Sink, Style, HTML, JSON,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{E, X};
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{self, Auth, Op, Reply, Request};

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("ApplicationController", "Rails"),
    ("ActionController", "Rails"),
    ("Sinatra", "Sinatra"),
    ("Grape", "Grape"),
    ("Hanami", "Hanami"),
    ("Roda", "Roda"),
    ("Padrino", "Padrino"),
];

pub(crate) struct RubyReader;

impl LanguageReader for RubyReader {
    fn name(&self) -> &'static str {
        "Ruby"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["rb", "ru"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut r = Ruby::default();
        for rel in repo.sources(&["rb", "ru"]) {
            if own(rel) {
                if let Some(text) = repo.text(rel) {
                    r.add_file(rel, &text);
                }
            }
        }
        // Pages of Rails by the path of their file.
        let views = repo
            .paths()
            .filter(|p| p.contains("app/views/"))
            .filter_map(|p| p.split_once("app/views/").map(|(_, v)| v.to_owned()))
            .collect();
        read_program(r, &views)
    }
}

/// Whether a file is code of the program and not a test or a migration.
fn own(rel: &str) -> bool {
    ![
        "spec/",
        "test/",
        "db/migrate/",
        "features/",
        "node_modules/",
    ]
    .iter()
    .any(|dir| rel.starts_with(dir) || rel.contains(&format!("/{dir}")))
}

/// The tables of `db/schema.rb` as types, named like the tables.
fn tables(r: &mut Ruby) {
    use super::tokens::syn::{Kind, Ty, TypeDecl};
    let mut found = Vec::new();
    for (file, x) in &r.p.top {
        let Some((Some(on), "define", args)) = ask(x) else {
            continue;
        };
        let schema = on
            .path()
            .is_some_and(|p| p.starts_with("ActiveRecord.Schema"))
            || matches!(&on.e, E::Index(b, _) if b.path().is_some_and(|p| p == "ActiveRecord.Schema"));
        let Some(f) = block_of(args).filter(|_| schema) else {
            continue;
        };
        for x in f.body().iter() {
            let Some((None, "create_table", args)) = ask(x) else {
                continue;
            };
            let (Some(E::Str(name)), Some(f)) = (plain(args).next().map(|x| &x.e), block_of(args))
            else {
                continue;
            };
            let mut d = TypeDecl::new(name, Kind::Struct, *file, x.line);
            let mut add = |name: &str, ty: &str, optional: bool| {
                let mut field = parse::field_of(name);
                field.ty = Ty::new(ty, Vec::new());
                if optional {
                    field.mods.push("optional".into());
                }
                d.fields.push(field);
            };
            let keyless = matches!(labelled(args, "id").map(|x| &x.e), Some(E::Bool(false)));
            if !keyless {
                let uuid =
                    matches!(labelled(args, "id").map(|x| &x.e), Some(E::Str(s)) if &**s == "uuid");
                add("id", if uuid { "uuid" } else { "integer" }, false);
            }
            for x in f.body().iter() {
                let Some((Some(_), kind, args)) = ask(x) else {
                    continue;
                };
                if matches!(kind, "index" | "check_constraint" | "foreign_key") {
                    continue;
                }
                let needed = matches!(labelled(args, "null").map(|x| &x.e), Some(E::Bool(false)));
                for x in plain(args) {
                    if let E::Str(name) = &x.e {
                        match kind {
                            "references" | "belongs_to" => {
                                add(&format!("{name}_id"), "integer", !needed)
                            }
                            _ => add(name, kind, !needed),
                        }
                    }
                }
            }
            found.push(d);
        }
    }
    for d in found {
        r.p.add_type(d);
    }
}

/// Where `config.ru` puts which application, and what stands in front of it.
fn rack(r: &Ruby, body: &[X], prefix: &str, front: &[String], out: &mut Vec<Mount>, depth: u8) {
    if depth > 8 {
        return;
    }
    let mut guards = front.to_vec();
    let mut maps = Vec::new();
    for x in body {
        let Some((None, name, args)) = ask(x) else {
            continue;
        };
        let first = plain(args).next();
        match (name, first) {
            ("map", Some(x)) => {
                if let (E::Str(at), Some(f)) = (&x.e, block_of(args)) {
                    maps.push((under(prefix, at), f.body()));
                }
            }
            ("use", Some(x)) => {
                let Some(path) = x.path() else { continue };
                match r.class(&path, "") {
                    Some(c) if r.is_a(c, APPS) => out.push(app(r, x, prefix, &guards)),
                    Some(c) => guards.push(c.name.clone()),
                    None => guards.push(path),
                }
            }
            ("run", Some(x)) => match ask(x) {
                Some((Some(on), "new", given)) if on.path().as_deref() == Some("Rack.URLMap") => {
                    for x in given.iter().map(|a| &a.v) {
                        let E::Map(all) = &x.e else { continue };
                        for (k, v) in all {
                            if let E::Str(at) = &k.e {
                                out.push(app(r, v, &under(prefix, at), &guards));
                            }
                        }
                    }
                }
                Some((Some(on), "new", given)) if on.path().as_deref() == Some("Rack.Cascade") => {
                    for x in plain(given) {
                        if let E::List(all) = &x.e {
                            out.extend(all.iter().map(|x| app(r, x, prefix, &guards)));
                        }
                    }
                }
                _ => out.push(app(r, x, prefix, &guards)),
            },
            _ => {}
        }
    }
    for (at, body) in maps {
        rack(r, &body, &at, &guards, out, depth + 1);
    }
}

/// `App`, `App.new` or `App.freeze.app` at a path.
fn app(r: &Ruby, x: &X, at: &str, guards: &[String]) -> Mount {
    let mut x = X::clone(x);
    while let Some((Some(on), ..)) = ask(&x) {
        let on = X::clone(on);
        x = on;
    }
    let path = x.path().unwrap_or_default();
    Mount {
        class: r.class(&path, "").map_or(path, |c| c.name.clone()),
        at: at.to_owned(),
        guards: guards.to_vec(),
    }
}

fn requires(r: &Ruby, name: &str) -> bool {
    r.p.top.iter().any(|(_, x)| {
        matches!(ask(x), Some((None, "require", args))
            if plain(args).any(|x| matches!(&x.e, E::Str(s) if &**s == name)))
    })
}

fn read_program(mut r: Ruby, views: &HashSet<String>) -> Found {
    tables(&mut r);
    r.learn();
    r.finish();
    let r = &r;
    let lang = RubyLang(r);
    let mut sink = Sink::new(&r.p, &lang);
    let mut rails = Rails::new(r);
    rails.run();
    let mut mounts = std::mem::take(&mut rails.mounts);
    for (i, f) in r.p.files.iter().enumerate() {
        if f.rel.ends_with(".ru") {
            let body: Vec<X> = (r.p.top.iter())
                .filter(|(file, _)| *file as usize == i)
                .map(|(_, x)| X::clone(x))
                .collect();
            rack(r, &body, "", &[], &mut mounts, 0);
        }
    }
    let mut all = rails.out;
    for route in &mut all.all {
        attach(r, &sink, route);
    }
    sinatra_apps(r, &sink, &mounts, &mut all);
    let inner = Grape::mounted(r);
    let mut names: Vec<&str> = Vec::new();
    for c in r.classes.iter().filter(|c| r.is_a(c, APIS)) {
        if !inner.contains(&c.name) && !names.contains(&c.name.as_str()) && !parent(r, &c.name) {
            names.push(&c.name);
        }
    }
    let mut grape = Grape::new(r, &mut sink);
    for name in names {
        for at in places(&mounts, name) {
            grape.api(name, &at);
        }
    }
    let Routes { all: more, unread } = std::mem::take(&mut grape.out);
    all.all.extend(more);
    all.unread.extend(unread);
    let known: HashSet<u32> = all.all.iter().map(|r| r.file).collect();
    for route in &all.all {
        operation(r, &mut sink, route, views);
    }
    for Unread {
        file,
        line,
        text,
        why,
    } in &all.unread
    {
        sink.look(*file, *line, text, why);
    }
    let skip = |file: u32| {
        r.p.rel(file).ends_with(".ru")
            || known.contains(&file)
            || r.p.uses(
                file,
                &["Rails", "Sinatra", "Grape", "ApplicationController"],
            )
    };
    for raw in generic::find(&r.p, &skip) {
        operation(
            r,
            &mut sink,
            &Route {
                fw: "generic",
                methods: raw.methods,
                path: raw.path,
                file: raw.file,
                line: raw.line,
                handler: raw.handler,
                name: raw.name,
                ..Route::default()
            },
            views,
        );
    }
    sink.nothing(USED);
    sink.found
}

/// Where an application is mounted; one that is not stands on its own.
fn places(mounts: &[Mount], name: &str) -> Vec<Mount> {
    let mut out: Vec<Mount> = Vec::new();
    for m in mounts.iter().filter(|m| m.class == name) {
        if !out.iter().any(|o| o.at == m.at) {
            out.push(m.clone());
        }
    }
    if out.is_empty() {
        out.push(Mount {
            class: name.to_owned(),
            at: String::new(),
            guards: Vec::new(),
        });
    }
    out
}

/// Whether other classes of the program are made from this one.
fn parent(r: &Ruby, name: &str) -> bool {
    r.classes.iter().any(|c| {
        c.name != name
            && c.parent
                .as_deref()
                .and_then(|p| r.class(p, &c.name))
                .is_some_and(|p| p.name == name)
    })
}

fn sinatra_apps(r: &Ruby, sink: &Sink<'_>, mounts: &[Mount], out: &mut Routes) {
    if requires(r, "sinatra") || requires(r, "sinatra/reloader") {
        // Routes at the top of any file belong to the one application.
        let mut app = App::new(r, out, "");
        for i in 0..r.p.files.len() as u32 {
            let body: Vec<X> =
                r.p.top
                    .iter()
                    .filter(|(f, _)| *f == i)
                    .map(|(_, x)| X::clone(x))
                    .collect();
            app.read(i, &body);
        }
        if let Some(at) = places(mounts, "Sinatra.Application").first() {
            app.finish(sink, at);
        }
    }
    let mut todo: Vec<Mount> = Vec::new();
    for c in r.classes.iter().filter(|c| r.is_a(c, APPS)) {
        if todo.iter().any(|m| m.class == c.name) {
            continue;
        }
        // Used by another application, or started on its own.
        let placed = mounts.iter().any(|m| m.class == c.name);
        if placed || !parent(r, &c.name) {
            todo.extend(places(mounts, &c.name));
        }
    }
    let mut done: HashSet<(String, String)> = HashSet::new();
    let mut under_others: Vec<Mount> = Vec::new();
    for at in &todo {
        for class in read_app(r, sink, at, out, &mut done) {
            under_others.push(Mount {
                class,
                ..at.clone()
            });
        }
    }
    for at in under_others {
        read_app(r, sink, &at, out, &mut done);
    }
}

/// Gives the applications this one passes requests to.
fn read_app(
    r: &Ruby,
    sink: &Sink<'_>,
    at: &Mount,
    out: &mut Routes,
    done: &mut HashSet<(String, String)>,
) -> Vec<String> {
    let name = at.class.as_str();
    if !done.insert((name.to_owned(), at.at.clone())) {
        return Vec::new();
    }
    let mut chain = vec![name.to_owned()];
    while chain.len() < 8 {
        let last = chain[chain.len() - 1].clone();
        let up = r.parts(&last).find_map(|c| c.parent.clone());
        match up.and_then(|p| r.class(&p, &last)) {
            Some(c) if !chain.contains(&c.name) => chain.push(c.name.clone()),
            _ => break,
        }
    }
    let mut app = App::new(r, out, name);
    for name in chain.iter().rev() {
        for part in r.parts(name) {
            app.read_class(part);
        }
    }
    let uses = std::mem::take(&mut app.uses);
    app.finish(sink, at);
    uses
}

// ----- operations -----

/// `:id` with the pattern stated elsewhere: `:id(\d+)`.
fn limited(path: &str, hints: &[(String, String)]) -> String {
    let part = |s: &str| {
        let known = s
            .strip_prefix(':')
            .and_then(|n| hints.iter().find(|(h, _)| h == n));
        match known {
            Some((_, p)) if !p.contains('/') => format!("{s}({p})"),
            _ => s.to_owned(),
        }
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// Values of the request that were declared outside of the code.
fn told(route: &Route) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    if let Some(Request::Bodies { bodies, .. }) = &route.request {
        for b in bodies {
            let needed = |name: &str| {
                let all = b.schema.get("required").and_then(Value::as_array);
                all.is_some_and(|all| all.iter().any(|n| n == name))
            };
            let all = b.schema.get("properties").and_then(Value::as_object);
            out.extend(
                all.into_iter()
                    .flatten()
                    .map(|(k, v)| (k.clone(), left_out(v, needed(k)))),
            );
        }
    }
    out.extend(
        route
            .params
            .iter()
            .map(|p| (p.name.clone(), left_out(&p.schema, p.required))),
    );
    out
}

/// The value of a parameter in the code: nothing when it was not sent.
fn left_out(schema: &Value, needed: bool) -> Value {
    let mut schema = schema.clone();
    if let Some(map) = schema.as_object_mut() {
        if !needed && map.contains_key("type") && !map.contains_key("default") {
            map.insert("nullable".to_owned(), Value::Bool(true));
        }
    }
    schema
}

fn operation(r: &Ruby, sink: &mut Sink<'_>, route: &Route, views: &HashSet<String>) {
    let style = Style {
        colon: true,
        types: false,
    };
    let (path, mut hints) = template(&limited(&route.path, &route.hints), style);
    let written = |name: &str| route.path.contains(&format!("{{{name}}}"));
    hints.extend(route.hints.iter().filter(|(n, _)| written(n)).cloned());
    let mut op = Op {
        path,
        file: sink.p.rel(route.file).to_owned(),
        line: route.line,
        framework: route.fw.to_owned(),
        handler: route.name.replace('.', "::"),
        deprecated: route.deprecated,
        host: route.host.clone(),
        ..Op::default()
    };
    add_hints(&mut op, &hints);
    for p in &route.params {
        add_param(&mut op.params, p.clone());
    }
    let logins = route.logins.clone();
    let view = view(&route.name, views);
    match &route.handler {
        Some(f) => {
            let body = RubyBody {
                names: placeholders(&op.path),
                json: if route.fw == "rails" {
                    view == Some(JSON)
                } else {
                    route.json
                },
                r,
                args: match route.fw {
                    "sinatra" => f
                        .params
                        .iter()
                        .filter_map(|p| p.names.first().cloned())
                        .collect(),
                    _ => Vec::new(),
                },
                mime: route.mime.clone(),
                told: told(route),
                config: route.config.clone(),
                parsed: route.parsed || route.fw == "generic",
                only_json: Cell::new(false),
            };
            let whole = composed(&route.before, f);
            let mut s = Scan::new(sink, &body, route.fw, &route.methods, &whole);
            if !route.vars.vars.is_empty() {
                for (name, v) in &route.vars.vars {
                    s.l.vars.entry(Rc::clone(name)).or_insert_with(|| v.clone());
                }
                s.note();
            }
            s.run(&whole);
            let mut taken = s.out;
            if logins.iter().any(|l| matches!(l, Login::Needs(_))) {
                taken.logins.clear();
            }
            if route.request.is_some() {
                taken.request = Request::None;
            }
            settle(&mut taken.request, route.parsed && !body.only_json.get());
            fill(&mut op, taken, logins);
            describe(&mut op, f.doc.as_deref());
        }
        None => {
            op.auth = combine(logins);
            // The code that may ask for a login was not found.
            if route.replies.is_empty() && view.is_none() && matches!(op.auth, Auth::None) {
                op.auth = Auth::Unknown;
            }
            op.request = if route.replies.is_empty() {
                Request::Unknown
            } else {
                Request::None
            };
        }
    }
    if let Some(request) = &route.request {
        op.request = request.clone();
        settle(&mut op.request, route.parsed);
    }
    stated(&mut op.replies, &route.replies);
    let good = |r: &Reply| r.status.is_none_or(|s| s < 400);
    if !op.replies.iter().any(good) {
        op.replies.push(match (route.fw, view, &route.handler) {
            // The page of the same name is shown.
            ("rails", Some(JSON), _) => reply(200, JSON, model::unknown_schema()),
            ("rails", Some(_), _) => reply(200, HTML, text()),
            ("rails", None, Some(_)) => empty(204),
            (_, _, None) | ("generic", ..) => unread(None),
            ("grape", ..) => empty(match route.methods.first().map(String::as_str) {
                Some("POST") => 201,
                Some("DELETE") => 204,
                _ => 200,
            }),
            _ => empty(200),
        });
    }
    if route.summary.is_some() {
        op.summary.clone_from(&route.summary);
    }
    if route.description.is_some() {
        op.description.clone_from(&route.description);
    }
    sink.add(&op, &route.methods);
}

/// What a description says about the answers, together with what the code does.
fn stated(all: &mut Vec<Reply>, said: &[Reply]) {
    for one in said {
        // `success Entity` is for whatever good status the code sends.
        let good = |r: &Reply| r.status.is_some_and(|s| (200..300).contains(&s));
        let same = all.iter().position(|r| r.status == one.status);
        let same = same.or_else(|| all.iter().position(good).filter(|_| good(one)));
        match same {
            Some(i) if one.schema.is_some() && !one.unknown => {
                all[i].schema.clone_from(&one.schema);
                all[i].mime.clone_from(&one.mime);
                all[i].unknown = false;
            }
            Some(_) => {}
            None => all.push(one.clone()),
        }
    }
}

/// The kind of page a Rails action shows when it says nothing else.
fn view(name: &str, views: &HashSet<String>) -> Option<&'static str> {
    let (class, action) = name.split_once("Controller#")?;
    let mut dir = String::new();
    for part in class.split("::") {
        for (i, c) in part.chars().enumerate() {
            if i == 0 && !dir.is_empty() {
                dir.push('/');
            } else if i > 0 && c.is_uppercase() {
                dir.push('_');
            }
            dir.extend(c.to_lowercase());
        }
    }
    let page = format!("{dir}/{action}.");
    let mut json = false;
    for v in views.iter().filter(|v| v.starts_with(&page)) {
        if v[page.len()..].starts_with("html") {
            return Some(HTML);
        }
        json |= v[page.len()..].starts_with("json");
    }
    json.then_some(JSON)
}
