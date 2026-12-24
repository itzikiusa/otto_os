//! Rust: Axum, Actix Web, Rocket, Warp, Poem, Salvo, Tide, Ntex, Gotham, Loco,
//! Dropshot, and any other framework with routes of a familiar shape.

mod attrs;
mod docs;
mod handler;
mod host;
mod items;
mod reply;
mod schema;
#[cfg(test)]
mod tests;
mod warp;

use std::collections::HashSet;
use std::rc::Rc;

use self::handler::{Handler, Read};
use self::host::{texts, RustHost, NO_METHOD};
use self::schema::Rust;
use super::tokens::eval::{host_of, Hit, Interp};
use super::tokens::generic;
use super::tokens::lex::Tok;
use super::tokens::out::{
    add_hints, binary, describe, empty, file_reply, placeholders, reply, template, text, unread,
    Hint, Login, Sink, Style, BYTES, FORM, JSON, MULTIPART, TEXT, TOO_DEEP,
};
use super::tokens::syn::{walk_all, Func, Program, Ty, E};
use super::tokens::value::V;
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{self, Op, Place, Reply, Request};

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("axum", "Axum"),
    ("actix_web", "Actix Web"),
    ("ntex", "Ntex"),
    ("rocket", "Rocket"),
    ("warp", "Warp"),
    ("poem", "Poem"),
    ("poem_openapi", "Poem"),
    ("salvo", "Salvo"),
    ("tide", "Tide"),
    ("gotham", "Gotham"),
    ("loco_rs", "Loco"),
    ("dropshot", "Dropshot"),
    ("rouille", "Rouille"),
    ("trillium", "Trillium"),
];

pub(crate) struct RustReader;

impl LanguageReader for RustReader {
    fn name(&self) -> &'static str {
        "Rust"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        repo.has_name("Cargo.toml") || repo.paths().any(|p| p.ends_with(".rs"))
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let all = repo.sources(&["rs"]);
        // Samples are only read in a repository that has nothing else.
        let (own, samples): (Vec<&str>, Vec<&str>) = all.into_iter().partition(|p| {
            !p.split('/')
                .any(|d| matches!(d, "examples" | "benches" | "example"))
        });
        let found = read_files(repo, &own);
        if found.ops.is_empty() && found.needs_look.is_empty() && !samples.is_empty() {
            let mut whole = own;
            whole.extend(samples);
            return read_files(repo, &whole);
        }
        found
    }
}

fn read_files(repo: &RepoFiles, files: &[&str]) -> Found {
    let mut p = Program::default();
    let mut tests: Vec<String> = Vec::new();
    for rel in files {
        if let Some(text) = repo.text(rel) {
            tests.extend(test_modules(rel, &text));
        }
    }
    let of_test = |rel: &str| {
        let stem = rel.trim_end_matches(".rs");
        tests.iter().any(|t| {
            stem == t
                || stem
                    .strip_prefix(t.as_str())
                    .is_some_and(|s| s.starts_with('/'))
        })
    };
    for rel in files.iter().filter(|rel| !of_test(rel)) {
        if let Some(text) = repo.text(rel) {
            items::add_file(&mut p, rel, &text);
        }
    }
    // Programs name their own library like any other crate.
    let manifests: Vec<&str> = repo.paths().filter(|p| p.ends_with("Cargo.toml")).collect();
    for rel in manifests {
        if let Some(text) = repo.text(rel) {
            items::add_crate(&mut p, rel, &text);
        }
    }
    read_program(&p)
}

/// Where the modules are that a file has in other files for tests only:
/// `#[cfg(test)] mod tests;`. Paths without their ending.
fn test_modules(rel: &str, text: &str) -> Vec<String> {
    let stem = rel.trim_end_matches(".rs");
    let (dir, name) = stem.rsplit_once('/').unwrap_or(("", stem));
    let home = match name {
        "mod" | "lib" | "main" => dir,
        _ => stem,
    };
    let after = text.split("#[cfg(test)]").skip(1);
    after
        .filter_map(|rest| {
            let mut rest = rest.trim_start();
            for word in ["pub(crate)", "pub(super)", "pub"] {
                rest = rest.strip_prefix(word).unwrap_or(rest).trim_start();
            }
            let (module, _) = rest.strip_prefix("mod ")?.split_once(';')?;
            let module = module.trim();
            let plain = module.chars().all(|c| c.is_alphanumeric() || c == '_');
            plain.then(|| {
                format!("{home}/{module}")
                    .trim_start_matches('/')
                    .to_owned()
            })
        })
        .collect()
}

pub(crate) fn read_program(p: &Program) -> Found {
    let host = RustHost::new(p);
    let mut sink = Sink::new(p, &Rust);
    let mut it = Interp::new(p, &host);
    it.run();
    let mut hits = it.hits();
    let mut done: HashSet<(u32, u32)> = HashSet::new();
    for hit in &mut hits {
        done.insert((hit.route.file, hit.route.line));
        operation(&mut sink, hit);
    }
    sink.looks_of(&it);
    traits(&mut sink);
    // A function may state a route without ever being added to a router.
    for f in &p.funcs {
        let fw = host.fw(p, f.file, "", &["actix-web", "ntex", "rocket"]);
        let near = p.uses(f.file, &["actix_web", "ntex", "rocket", "rocket_okapi"]);
        let owner = f.owner.as_deref().and_then(|o| p.types.get(o));
        let of_trait = owner.is_some_and(|all| {
            let marks = ["api_description"];
            all.iter().any(|d| d.attr(&marks).is_some())
        });
        let dropshot = p.uses(f.file, &["dropshot"]) && !of_trait;
        let mut all = if dropshot {
            attrs::dropshot(f).into_iter().collect()
        } else {
            Vec::new()
        };
        if fw.is_some() && near {
            all.extend(attrs::stated(f));
        }
        for s in all {
            if done.insert((f.file, s.line)) {
                let text = format!("{} {}", s.methods.join("|"), s.path);
                sink.look(
                    f.file,
                    s.line,
                    &text,
                    "The function states a route, but nothing that adds it to a router was found.",
                );
            }
        }
    }
    let known = |file: u32| {
        p.uses(
            file,
            &[
                "axum",
                "axum_extra",
                "actix_web",
                "ntex",
                "rocket",
                "warp",
                "poem",
                "poem_openapi",
                "salvo",
                "tide",
                "gotham",
                "loco_rs",
                "dropshot",
                "reqwest",
            ],
        )
    };
    for raw in generic::find(p, &known) {
        let style = Style {
            colon: true,
            types: false,
        };
        let (path, hints) = template(&raw.path, style);
        let mut op = Op {
            path,
            file: p.rel(raw.file).to_owned(),
            line: raw.line,
            framework: "generic".to_owned(),
            handler: raw.name.clone(),
            ..Op::default()
        };
        if let Some(f) = &raw.handler {
            let names = placeholders(&op.path);
            let read = Handler::new(&mut sink, "generic", &raw.methods, names, f).read(f);
            fill(&mut op, read, &[]);
            describe(&mut op, f.doc.as_deref());
        } else {
            op.request = Request::Unknown;
            op.replies = vec![unread(None)];
        }
        add_hints(&mut op, &hints);
        sink.add(&op, &raw.methods);
    }
    sink.nothing(USED);
    sink.found
}

/// The endpoints of a trait with `#[dropshot::api_description]`.
fn traits(sink: &mut Sink<'_>) {
    let p = sink.p;
    let mut all: Vec<_> = p
        .types
        .values()
        .flatten()
        .filter(|d| d.attr(&["api_description"]).is_some())
        .collect();
    all.sort_by_key(|d| (d.file, d.line));
    for d in all {
        for f in p.methods(&d.name).filter(|f| f.file == d.file) {
            let Some(s) = attrs::dropshot(f) else {
                continue;
            };
            let (path, hints) = template(&s.path, Style::default());
            let mut op = Op {
                path,
                file: p.rel(f.file).to_owned(),
                line: s.line,
                framework: "dropshot".to_owned(),
                handler: f.title(),
                ..Op::default()
            };
            details(sink, &mut op, f, "dropshot", &s.methods, &[], (&hints, ""));
            sink.add(&op, &s.methods);
        }
    }
}

fn style(fw: &str) -> Style {
    Style {
        colon: matches!(fw, "axum" | "loco" | "poem" | "tide" | "gotham"),
        types: false,
    }
}

fn operation(sink: &mut Sink<'_>, hit: &mut Hit) {
    let host = host_of(&mut hit.guards);
    let hit = &*hit;
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let route = &hit.route;
    if route.methods.iter().any(|m| m == NO_METHOD) {
        let why = "The method of this route is only known at run time.";
        return sink.look(route.file, route.line, &whole, why);
    }
    // Rocket writes the query into the path.
    let (path, query) = match whole.split_once('?') {
        Some((path, query)) if hit.fw == "rocket" => (path, query),
        _ => (&*whole, ""),
    };
    let (path, hints) = template(path, style(hit.fw));
    let title = match &route.extra {
        V::Str(s) => s.to_string(),
        V::Rec(r) => r.get("name").text().unwrap_or_default(),
        _ => String::new(),
    };
    let func = route.handler.fun();
    let mut op = Op {
        path,
        file: sink.p.rel(route.file).to_owned(),
        line: route.line,
        host,
        framework: hit.fw.to_owned(),
        handler: func
            .filter(|f| !f.name.is_empty())
            .map_or(title.clone(), |f| f.title()),
        ..Op::default()
    };
    if hit.loose {
        op.notes.push(
            "It was not seen where this router is served, so a prefix may be missing.".to_owned(),
        );
    }
    match func {
        Some(f) if hit.fw == "warp" => warp_route(sink, &mut op, f, hit),
        Some(f) => {
            let logins: Vec<Login> = hit.guards.iter().map(|g| sink.login(g)).collect();
            if let V::Rec(r) = &route.extra {
                gotham_types(sink, &mut op, f, r);
            }
            details(
                sink,
                &mut op,
                f,
                hit.fw,
                &route.methods,
                &logins,
                (&hints, query),
            );
        }
        None if is_files(&title) => {
            op.summary = Some("Static files".to_owned());
            let one = route
                .handler
                .rec("files")
                .and_then(|r| r.get("file").text());
            op.replies = vec![match one.as_deref() {
                Some(name) if hit.fw == "tide" => tide_file(name),
                one => file_reply(one),
            }];
            op.auth = sink.auth(&hit.guards, Vec::new());
        }
        None if route.handler.rec("redirect").is_some() => {
            let status = route.handler.rec("redirect").map(|r| r.get("status"));
            op.replies = vec![match status {
                Some(V::Num(n)) => empty(n),
                _ => unread(None),
            }];
            op.auth = sink.auth(&hit.guards, Vec::new());
        }
        None if title == "monitoring" => {
            let ok = model::object_schema(
                vec![("ok".to_owned(), serde_json::json!({"type": "boolean"}))],
                vec!["ok".to_owned()],
            );
            op.handler = op.path.trim_start_matches(['/', '_']).to_owned();
            op.replies = vec![reply(200, JSON, ok)];
            op.auth = sink.auth(&hit.guards, Vec::new());
        }
        None => {
            op.request = Request::Unknown;
            op.replies = vec![unread(None)];
            let auth = sink.auth(&hit.guards, Vec::new());
            op.auth = match auth {
                model::Auth::None => model::Auth::Unknown,
                known => known,
            };
        }
    }
    add_hints(&mut op, &hints);
    sink.add(&op, &route.methods);
}

/// Tide looks into the file and knows only a few endings, so other text files
/// are sent as bytes.
fn tide_file(name: &str) -> Reply {
    let known = file_reply(Some(name));
    let text_file = known
        .mime
        .as_deref()
        .is_some_and(|m| m.starts_with("text/"));
    let ending = name.rsplit('.').next().unwrap_or("");
    match ending {
        "html" | "css" => known,
        "js" | "mjs" => reply(200, "application/javascript", text()),
        "xml" => reply(200, "application/xml", text()),
        _ if text_file => reply(200, BYTES, binary()),
        _ => known,
    }
}

fn is_files(title: &str) -> bool {
    [
        "Files",
        "ServeDir",
        "ServeFile",
        "StaticDir",
        "StaticFile",
        "FileServer",
        "Static",
        "Embedded",
    ]
    .iter()
    .any(|w| title.contains(w))
}

/// Everything a function and its attributes say about the operation.
fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    fw: &str,
    methods: &[String],
    logins: &[Login],
    extra: (&[Hint], &str),
) {
    let (hints, query) = extra;
    let mode = if f.attr(&["oai"]).is_some() {
        "poem-openapi"
    } else {
        fw
    };
    walk_all(&f.body(), &mut |x| {
        if let E::Cut = &x.e {
            sink.look(f.file, x.line, "..", TOO_DEEP);
        }
    });
    let names: Vec<String> = hints.iter().map(|(n, _)| n.clone()).collect();
    let mut set: Vec<(String, Rc<[Tok]>)> = Vec::new();
    let mut h = Handler::new(sink, mode, methods, names, f);
    let read = if fw == "rocket" {
        let stated = attrs::stated(f)
            .into_iter()
            .find(|s| methods.is_empty() || s.methods.iter().any(|m| methods.contains(m)));
        let data = stated.as_ref().and_then(|s| {
            let (_, v) = s.set.iter().find(|(k, _)| k == "data")?;
            v.first()?.text().map(str::to_owned)
        });
        h.rocket(f, query, data.as_deref());
        h.finish(f)
    } else {
        h.read(f)
    };
    let mut logins = logins.to_vec();
    if let Some(s) = attrs::oai(f).or_else(|| attrs::dropshot(f)) {
        set.extend(s.set);
    }
    fill(op, read, &logins);
    describe(op, f.doc.as_deref());
    let documented = attrs::utoipa(f);
    let by_salvo = f.attr(&["endpoint"]).filter(|_| fw == "salvo");
    if let Some(s) = documented {
        set.extend(s.set);
    } else if let Some(a) = by_salvo {
        schema::pairs(&a.args, &mut set);
        Handler::new(sink, mode, methods, Vec::new(), f).by_salvo(op, f);
    }
    if set.is_empty() {
        return;
    }
    // A form of dropshot is told by the content type of the endpoint.
    let form = set.iter().any(|(k, v)| {
        k == "content_type"
            && v.first()
                .and_then(Tok::text)
                .is_some_and(|t| t.contains("urlencoded"))
    });
    if let (true, Request::Bodies { bodies, .. }) = (form && fw == "dropshot", &mut op.request) {
        for b in bodies.iter_mut().filter(|b| b.mime == JSON) {
            b.mime = FORM.to_owned();
        }
    }
    Handler::new(sink, mode, methods, Vec::new(), f).stated(op, &set);
    if let Some(login) = docs::security(sink.p, &set) {
        logins.push(login);
        op.auth = super::tokens::out::combine(logins);
    }
}

/// Put what the handler says into the operation.
fn fill(op: &mut Op, read: Read, logins: &[Login]) {
    for p in read.params {
        super::tokens::out::add_param(&mut op.params, p);
    }
    op.request = read.request;
    op.replies = read.replies;
    op.notes.extend(read.notes);
    let mut all = logins.to_vec();
    all.extend(read.logins);
    op.auth = super::tokens::out::combine(all);
}

/// Types a Gotham route takes its path and query apart with.
fn gotham_types(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, r: &super::tokens::value::Rec) {
    for (key, place) in [("path", Place::Path), ("query", Place::Query)] {
        let V::Name(name) = r.get(key) else { continue };
        let names = placeholders(&op.path);
        let mut h = Handler::new(sink, "gotham", &[], names, f);
        h.typed(&Ty::new(&name, Vec::new()), place);
        let read = h.out;
        for p in read.params {
            super::tokens::out::add_param(&mut op.params, p);
        }
    }
}

/// A Warp route: its filters say what it takes, its function what it answers.
fn warp_route(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, hit: &Hit) {
    let V::Rec(alt) = &hit.route.extra else {
        return;
    };
    let names = texts(&alt.get("names"));
    let mut logins: Vec<Login> = hit.guards.iter().map(|g| sink.login(g)).collect();
    let mut h = Handler::new(sink, "warp", &hit.route.methods, Vec::new(), f);
    let ty_of = |v: Option<&V>| match v {
        Some(V::Name(n)) => named_type(n),
        _ => Ty::default(),
    };
    for (i, entry) in alt.get("takes").items().iter().enumerate() {
        let V::List(entry) = entry else { continue };
        let name = names.get(i).cloned().unwrap_or_default();
        let kind = entry.first().and_then(V::as_str).unwrap_or("");
        match kind {
            "path" => h.param(Place::Path, &name, &ty_of(entry.get(1)), true),
            "query" => h.typed(&ty_of(entry.get(1)), Place::Query),
            "header" | "header?" => {
                let name = entry.get(1).and_then(V::text).unwrap_or_default();
                h.param(Place::Header, &name, &ty_of(entry.get(2)), kind == "header");
            }
            "cookie" | "cookie?" => {
                let name = entry.get(1).and_then(V::text).unwrap_or_default();
                let text = Ty::new("String", Vec::new());
                h.param(Place::Cookie, &name, &text, kind == "cookie");
            }
            "multipart" => {
                h.take(MULTIPART, &Ty::default(), false);
                h.parts = true;
            }
            "socket" => h.out.socket = true,
            "body" => {
                let of = ty_of(entry.get(2));
                match entry.get(1).and_then(V::as_str) {
                    Some("json") => h.take(JSON, &of, false),
                    Some("form") => h.take(FORM, &of, false),
                    Some("text") => h.take(TEXT, &Ty::new("String", Vec::new()), false),
                    _ => h.take(BYTES, &Ty::new("Bytes", Vec::new()), false),
                }
            }
            _ => {}
        }
    }
    let read = h.answers(f);
    logins.extend(read.logins.iter().cloned());
    let own = Read {
        logins: Vec::new(),
        ..read
    };
    fill(op, own, &logins);
    if op.replies.is_empty() {
        op.replies.push(empty(200));
    }
    describe(op, f.doc.as_deref());
}

/// A type from the text it was kept as.
fn named_type(text: &str) -> Ty {
    use super::tokens::lex::{lex_part, Dialect};
    super::tokens::types::ty(
        Dialect::Rust,
        &lex_part(Dialect::Rust, &text.replace('.', "::"), 1),
    )
}
