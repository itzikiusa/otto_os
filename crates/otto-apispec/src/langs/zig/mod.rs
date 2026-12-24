//! Zig: http.zig, Zap, Jetzig, Tokamak, and any other code with routes of a
//! familiar shape.

mod body;
mod host;
mod items;
mod schema;
#[cfg(test)]
mod tests;
mod views;

use std::cell::Cell;
use std::rc::Rc;

use self::body::{has, ready, shown, zap_scheme, ZigBody};
use self::host::{imported, ZigHost};
use self::schema::Zig;
use super::tokens::eval::{Guard, Hit, Interp};
use super::tokens::generic;
use super::tokens::lex::Tok;
use super::tokens::out::{
    add_body, add_hints, add_param, add_reply, binary, combine, describe, empty, param,
    placeholders, reply, settle, template, text, unread, Login, Sink, Style, BYTES, HTML, JSON,
    TEXT,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{Func, Program, Ty};
use super::tokens::value::{Rec, V};
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{Op, Place, Request};

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("httpz", "http.zig"),
    ("zap", "Zap"),
    ("jetzig", "Jetzig"),
    ("tokamak", "Tokamak"),
];

pub(crate) struct ZigReader;

impl LanguageReader for ZigReader {
    fn name(&self) -> &'static str {
        "Zig"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["zig"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut p = Program::default();
        for rel in repo.sources(&["zig"]) {
            if own(rel) {
                if let Some(text) = repo.text(rel) {
                    items::add_file(&mut p, rel, &text);
                }
            }
        }
        let pages: Vec<&str> = repo.paths().filter(|rel| rel.ends_with(".zmpl")).collect();
        read_program(&p, &pages)
    }
}

/// Whether a file is part of the program, not of its build or of a package.
fn own(rel: &str) -> bool {
    let mut dirs = rel.split('/').rev();
    dirs.next() != Some("build.zig")
        && !dirs.any(|d| {
            matches!(
                d,
                "zig-cache" | ".zig-cache" | "zig-out" | "zig-pkg" | "deps"
            )
        })
}

pub(crate) fn read_program(p: &Program, pages: &[&str]) -> Found {
    let host = ZigHost::new(p);
    let mut sink = Sink::new(p, &Zig);
    let mut it = Interp::new(p, &host);
    it.run();
    host.rest(&mut it);
    for hit in it.hits() {
        operation(&mut sink, &hit, pages);
    }
    sink.looks_of(&it);
    for view in views::views(p) {
        let methods = [view.method.to_owned()];
        let mut op = start(&sink, "jetzig", view.f.file, view.f.line, &view.path);
        op.handler = view.f.title();
        let how = ZigBody {
            page: views::page(p, &view.f, pages),
            ..read_as(&view.f, view.formats)
        };
        let logins = view
            .before
            .iter()
            .map(|f| sink.login_in(&f.name, &[&f.src]))
            .collect();
        details(&mut sink, &mut op, &view.f, &methods, logins, &how);
        for first in &view.before {
            let how = ZigBody {
                before: true,
                ..read_as(first, Vec::new())
            };
            answers_too(&mut sink, &mut op, &view.f, first, &how);
        }
        sink.add(&op, &methods);
    }
    for ready in views::ready(p) {
        let mut op = start(&sink, "jetzig", ready.file, ready.line, &ready.path);
        op.auth = combine(Vec::new());
        op.replies = vec![match ready.status {
            204 | 304 => empty(ready.status),
            status => reply(status, &ready.mime, text()),
        }];
        sink.add(&op, &[ready.method]);
    }
    for raw in generic::find(p, &|file| imported(p, file).is_some()) {
        let mut op = start(&sink, "generic", raw.file, raw.line, &raw.path);
        op.handler.clone_from(&raw.name);
        match &raw.handler {
            Some(f) => {
                let how = read_as(f, Vec::new());
                details(&mut sink, &mut op, f, &raw.methods, Vec::new(), &how);
            }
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

/// How a function is to be read.
fn read_as(f: &Func, formats: Vec<String>) -> ZigBody {
    let ret = f.ret.as_ref().map(|t| t.inside(&["!", "?"]));
    ZigBody {
        form: has(&f.src, "parseBody") && !has(&f.src, "parseQuery"),
        formats,
        typed: ret.is_some_and(|t| !t.is(&["void", "", "anytype"])),
        sent: Cell::new(false),
        gives: ret.cloned().unwrap_or_default(),
        before: false,
        page: false,
    }
}

fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    methods: &[String],
    logins: Vec<Login>,
    how: &ZigBody,
) {
    let fw = op.framework.clone();
    let mut s = Scan::new(sink, how, &fw, methods, f);
    s.run(f);
    let mut taken = s.out;
    // Reading the header by hand says less than a guard does.
    if logins.iter().any(|l| matches!(l, Login::Needs(_))) {
        taken.logins.clear();
    }
    fill(op, taken, logins);
    settle(&mut op.request, false);
    if op.replies.is_empty() && fw != "tokamak" {
        op.replies.push(match &*fw {
            "generic" => unread(None),
            _ => empty(200),
        });
    }
    describe(op, f.doc.as_deref());
}

fn operation(sink: &mut Sink<'_>, hit: &Hit, pages: &[&str]) {
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let ends = hit.fw == "zap" && hit.route.extra.rec("endpoint").is_some();
    let f = hit.route.handler.fun().filter(|_| ends);
    let Some(one) = f.and_then(|f| one_below(sink.p, f)) else {
        operation_at(sink, hit, pages, whole, None);
        return;
    };
    // An endpoint of Zap gets everything below its path.
    let below = format!("{}/{{{}}}", whole.trim_end_matches('/'), one.name);
    if !one.only {
        operation_at(sink, hit, pages, whole, None);
    }
    operation_at(sink, hit, pages, below, Some(&one));
}

/// The value a handler cuts from the end of the path.
struct One {
    name: String,
    ty: Option<Ty>,
    file: u32,
    /// Without it the handler does nothing.
    only: bool,
}

fn one_below(p: &Program, f: &Func) -> Option<One> {
    // `path[self.path.len + 1 ..]`
    fn cuts(toks: &[Tok]) -> bool {
        toks.iter().any(|t| {
            let kids = t.kids();
            let len = kids.iter().position(|k| k.is("len"));
            let after = len.and_then(|i| kids.get(i + 1..)).unwrap_or(&[]);
            let one = t.group("[") && after.len() == 3 && after[0].is("+") && after[2].is("..");
            one && &*after[1].s == "1" || cuts(kids)
        })
    }
    fn words<'t>(toks: &'t [Tok], out: &mut Vec<&'t str>) {
        for t in toks {
            out.extend(t.id());
            words(t.kids(), out);
        }
    }
    /// The name a value gets: `if (self.numberOf(path)) |number|`.
    fn kept(toks: &[Tok], by: &str) -> Option<String> {
        toks.iter().enumerate().find_map(|(i, t)| {
            let mut inner = Vec::new();
            words(t.kids(), &mut inner);
            if !inner.contains(&by) {
                return None;
            }
            let bar = |i: usize| toks.get(i).is_some_and(|t| t.is("|"));
            let name = toks.get(i + 2).and_then(Tok::id);
            let here = name.filter(|_| t.group("(") && bar(i + 1) && bar(i + 3));
            here.map(str::to_owned).or_else(|| kept(t.kids(), by))
        })
    }
    /// Whether the path is also compared as a whole.
    fn compares(toks: &[Tok]) -> bool {
        toks.iter().enumerate().any(|(i, t)| {
            t.is("eql") || t.is("==") && i > 0 && toks[i - 1].is("len") || compares(t.kids())
        })
    }
    let only = !compares(&f.src);
    if cuts(&f.src) {
        return Some(One {
            name: "id".to_owned(),
            ty: None,
            file: f.file,
            only,
        });
    }
    let mut all = Vec::new();
    words(&f.src, &mut all);
    all.iter().find_map(|word| {
        let by = p
            .named(word)
            .find(|g| g.file == f.file && g.owner == f.owner && cuts(&g.src))?;
        Some(One {
            name: kept(&f.src, word).unwrap_or_else(|| "id".to_owned()),
            ty: by.ret.as_ref().map(|t| t.inside(&["!", "?"]).clone()),
            file: by.file,
            only,
        })
    })
}

fn operation_at(
    sink: &mut Sink<'_>,
    hit: &Hit,
    pages: &[&str],
    mut whole: String,
    one: Option<&One>,
) {
    let route = &hit.route;
    // Tokamak reads the query into a value when the path ends like this.
    let asks = hit.fw == "tokamak" && whole.ends_with('?');
    if asks {
        whole.pop();
    }
    let mut op = start(sink, hit.fw, route.file, route.line, &whole);
    if hit.loose {
        op.notes.push(
            "It was not seen where this router is served, so a prefix may be missing.".to_owned(),
        );
    }
    let own = hit.guards.len() - route.guards.len().min(hit.guards.len());
    let guards: &[Guard] = if route.extra.rec("alone").is_some() {
        &hit.guards[own..]
    } else {
        &hit.guards
    };
    let logins: Vec<Login> = guards
        .iter()
        .map(|g| zap_scheme(&g.name).unwrap_or_else(|| sink.login(g)))
        .collect();
    match &route.handler {
        V::Fun(f, _) => {
            op.handler = f.title();
            let how = ZigBody {
                page: views::page(sink.p, f, pages),
                ..read_as(f, Vec::new())
            };
            details(sink, &mut op, f, &route.methods, logins, &how);
            if let (Some(r), "tokamak") = (route.extra.rec("route"), hit.fw) {
                bound(sink, &mut op, f, r, asks);
            }
            if hit.fw == "tokamak" {
                given(sink, &mut op, f, &how);
            }
            if let Some(r) = route.extra.rec("endpoint") {
                denied(sink, &mut op, f, r, &hit.guards);
            }
        }
        V::Rec(r) if r.tag == "files" => {
            op.summary = Some("Static files".to_owned());
            op.replies = vec![reply(200, BYTES, binary())];
            op.auth = combine(logins);
        }
        V::Rec(r) if r.tag == "ready" => {
            op.auth = combine(logins);
            op.replies = vec![sent(r)];
        }
        _ => {
            op.auth = combine(logins);
            unknown(&mut op);
        }
    }
    if let Some(one) = one {
        let schema = match &one.ty {
            Some(ty) => sink.schema(ty, one.file),
            None => text(),
        };
        op.params.retain(|p| p.name != one.name);
        add_param(&mut op.params, param(Place::Path, &one.name, schema, true));
    } else if hit.fw == "zap" && route.extra.rec("endpoint").is_some() {
        op.notes
            .push("Every path that starts with this one reaches the same function.".to_owned());
    }
    sink.add(&op, &route.methods);
}

/// The answer of a route that only sends a value: `tk.send("Hello")`.
fn sent(r: &Rec) -> crate::model::Reply {
    let value = r.get("value");
    match r.get("what").text().as_deref() {
        Some("redirect") => empty(302),
        Some("swagger.json") => reply(200, JSON, serde_json::json!({"type": "object"})),
        Some("swagger.ui") => reply(200, HTML, text()),
        _ => match &value {
            V::Str(_) => reply(200, TEXT, text()),
            V::Name(_) => ready(value.last()).map_or_else(|| unread(None), empty),
            _ => unread(Some(200)),
        },
    }
}

/// The parameters of a handler of Tokamak: first what the program provides,
/// then those of the path, the query and the body.
fn bound(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, r: &Rec, asks: bool) {
    let names = placeholders(&op.path);
    let body = matches!(r.get("body"), V::Bool(true));
    let tail = names.len() + usize::from(asks) + usize::from(body);
    let Some(from) = f.params.len().checked_sub(tail) else {
        return;
    };
    let mut types = f.params[from..].iter().map(|p| &p.ty);
    for (name, ty) in names.iter().zip(types.by_ref()) {
        let schema = sink.schema(ty, f.file);
        add_param(&mut op.params, param(Place::Path, name, schema, true));
    }
    if let Some(ty) = types.by_ref().next().filter(|_| asks) {
        for one in sink.params_of(ty, Place::Query, f.file).unwrap_or_default() {
            add_param(&mut op.params, one);
        }
    }
    if let Some(ty) = f.params.last().map(|p| &p.ty).filter(|_| body) {
        let schema = sink.schema(ty, f.file);
        add_body(&mut op.request, JSON, schema);
    }
}

/// What a handler of Tokamak gives back is what it answers.
fn given(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, how: &ZigBody) {
    let none = Ty::default();
    let ret = f.ret.as_ref().map_or(&none, |t| t.inside(&["!", "?"]));
    if how.sent.get() {
        return;
    }
    let new = match (ret.name.as_str(), shown(sink, ret, f.file)) {
        ("void", _) => empty(204),
        (_, Some((mime, schema))) => reply(200, mime, schema),
        _ => unread(None),
    };
    add_reply(&mut op.replies, new);
}

/// What an endpoint of Zap answers without a login.
fn denied(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, r: &Rec, guards: &[Guard]) {
    if !guards.iter().any(|g| zap_scheme(&g.name).is_some()) {
        return;
    }
    let V::Fun(other, _) = r.get("unauthorized") else {
        add_reply(&mut op.replies, empty(405));
        return;
    };
    let how = read_as(&other, Vec::new());
    answers_too(sink, op, f, &other, &how);
}

/// The answers of another function that runs for the same request.
fn answers_too(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, other: &Rc<Func>, how: &ZigBody) {
    let methods = [op.method.clone()];
    let fw = op.framework.clone();
    let mut s = Scan::new(sink, how, &fw, &methods, f);
    s.also(other);
    for reply in s.out.replies {
        add_reply(&mut op.replies, reply);
    }
}
