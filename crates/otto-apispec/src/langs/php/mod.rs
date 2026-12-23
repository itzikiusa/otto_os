//! PHP: Laravel and Lumen, Symfony, Slim, and any other code with routes of a
//! familiar shape.

mod body;
mod eloquent;
mod host;
mod items;
mod schema;
mod symfony;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use self::body::{laravel_login, ready, PhpBody};
use self::eloquent::migration;
use self::host::{imported, own_guards, PhpHost};
use self::schema::Php;
use self::symfony::{configured, imported as imported_here, pages, tidy, Front, Listing, Names, Security};
use super::tokens::eval::{host_of, kept, Guard, Hit, Interp};
use super::tokens::generic;
use super::tokens::out::{
    add_hints, combine, describe, empty, placeholders, reply, template, text, unread, Login, Sink, Style, HTML,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{Func, Program, E};
use super::tokens::value::V;
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{Op, Request};
use crate::NeedsLook;

pub(crate) struct PhpReader;

/// Configuration next to the code, with the name of each file.
#[derive(Default)]
pub(crate) struct Settings {
    /// The YAML files of the configuration.
    pub routes: Vec<(String, String)>,
    pub security: Option<String>,
    /// The files that make the tables of Laravel, the oldest first.
    pub migrations: Vec<String>,
}

impl LanguageReader for PhpReader {
    fn name(&self) -> &'static str {
        "PHP"
    }

    fn applies(&self, repo: &RepoFiles) -> bool {
        !repo.sources(&["php"]).is_empty()
    }

    fn read(&self, repo: &RepoFiles) -> Found {
        let mut p = Program::default();
        for rel in repo.sources(&["php"]) {
            if own(rel) {
                if let Some(text) = repo.text(rel) {
                    items::add_file(&mut p, rel, &text);
                }
            }
        }
        let mut settings = Settings::default();
        for rel in repo.sources(&["yaml", "yml"]) {
            if rel.ends_with("config/packages/security.yaml") {
                settings.security = repo.text(rel);
            } else if rel.starts_with("config/") || rel.contains("/config/") {
                settings
                    .routes
                    .extend(repo.text(rel).map(|text| (rel.to_owned(), text)));
            }
        }
        for rel in repo.sources(&["php"]) {
            if rel.contains("database/migrations/") {
                settings.migrations.extend(repo.text(rel));
            }
        }
        read_program(&p, &settings)
    }
}

/// Whether a file is code of the program, not a page, a cache or a migration.
fn own(rel: &str) -> bool {
    !rel.ends_with(".blade.php")
        && !["storage/", "bootstrap/cache/", "var/cache/", "database/migrations/", "lang/"]
            .iter()
            .any(|dir| rel.starts_with(dir) || rel.contains(&format!("/{dir}")))
}

pub(crate) fn read_program(p: &Program, settings: &Settings) -> Found {
    let mut names = Names::default();
    for (_, text) in &settings.routes {
        names.read(text);
    }
    let mut listing = Listing::default();
    for (rel, _) in &settings.routes {
        if rel.contains("config/routes") || rel.contains("config/routing") {
            let root = Front { at: rel.clone(), ..Front::default() };
            configured(&settings.routes, &names, &root, &mut listing, 0);
        }
    }
    let host = PhpHost::new(p);
    let mut lang = Php::default();
    for text in &settings.migrations {
        migration(text, &mut lang.tables);
    }
    lang.read_repositories(p);
    let mut sink = Sink::new(p, &lang);
    let mut it = Interp::new(p, &host);
    it.run();
    host.rest(&mut it, &listing.fronts);
    for front in imported_here(p, &host.imports.borrow()) {
        if settings.routes.iter().any(|(rel, _)| *rel == front.at) {
            configured(&settings.routes, &names, &front, &mut listing, 0);
        } else {
            listing.fronts.push(front);
        }
    }
    let how = Logins {
        host: &host,
        bearer: by_token(&mut it),
        security: settings.security.as_deref().map(Security::read).unwrap_or_default(),
        names,
    };
    for hit in it.hits() {
        operation(&mut sink, &hit, &how);
    }
    sink.looks_of(&it);
    let mut looks = Vec::new();
    let found = pages(p, &listing.fronts, &how.names, &mut |file, line, text| looks.push((file, line, text)));
    for (file, line, text) in looks {
        sink.look(file, line, &text, "The path of this route is only known at run time.");
    }
    for (file, line, text) in listing.looks {
        sink.found.needs_look.push(NeedsLook {
            file,
            line,
            text,
            reason: "These routes come from a package.".to_owned(),
        });
    }
    for page in found {
        let mut op = start(&sink, "symfony", page.f.file, page.line, &page.path);
        op.host.clone_from(&page.host);
        action(&mut sink, &mut op, &page.f, &page.methods, &how);
        sink.add(&op, &page.methods);
    }
    for route in listing.routes {
        let mut op = start(&sink, "symfony", 0, route.line, &route.path);
        op.file.clone_from(&route.file);
        op.host.clone_from(&route.host);
        op.handler.clone_from(&route.controller);
        let (class, name) = route.controller.split_once("::").unwrap_or((&route.controller, "__invoke"));
        let class = class.rsplit('\\').next().unwrap_or(class);
        match (p.method(class, name).cloned(), route.ready) {
            (_, Some(status)) => {
                op.replies = vec![reply(status, HTML, text())];
                op.auth = combine(vec![how.security.login(&op.path, false)]);
            }
            (Some(f), None) => action(&mut sink, &mut op, &f, &route.methods, &how),
            (None, None) => unknown(&mut op),
        }
        sink.add(&op, &route.methods);
    }
    for raw in generic::find(p, &|file| imported(p, file).is_some()) {
        let mut op = start(&sink, "generic", raw.file, raw.line, &raw.path);
        op.handler.clone_from(&raw.name);
        match &raw.handler {
            Some(f) => details(&mut sink, &mut op, f, &raw.methods, Vec::new(), &[]),
            None => unknown(&mut op),
        }
        sink.add(&op, &raw.methods);
    }
    sink.found
}

/// What decides about logins outside of the handlers.
struct Logins<'h> {
    host: &'h PhpHost,
    /// Whether `auth` alone means a token.
    bearer: bool,
    security: Security,
    names: Names,
}

/// The guard `config/auth.php` makes the usual one.
fn by_token(it: &mut Interp<'_>) -> bool {
    let p = it.p;
    let settings = p.top.iter().find_map(|(file, x)| match &x.e {
        E::Return(Some(v)) if p.rel(*file).ends_with("config/auth.php") => Some((*file, v)),
        _ => None,
    });
    let Some((file, x)) = settings else {
        return false;
    };
    let env = it.outside(file);
    let all = it.eval(x, &env);
    let guard = all.at("defaults").at("guard").text().unwrap_or_default();
    let driver = all.at("guards").at(&guard).at("driver").text();
    driver.is_some_and(|d| d != "session")
}

fn start(sink: &Sink<'_>, fw: &str, file: u32, line: u32, path: &str) -> Op {
    let style = Style {
        colon: matches!(fw, "slim" | "generic"),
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

/// Read a handler. `bound` are parameters of the path the program looks up itself.
fn details(
    sink: &mut Sink<'_>,
    op: &mut Op,
    f: &Rc<Func>,
    methods: &[String],
    logins: Vec<Login>,
    bound: &[String],
) {
    let fw = op.framework.clone();
    let names = placeholders(&op.path);
    let mut body = PhpBody::default();
    body.bound = bound.to_vec();
    body.names.clone_from(&names);
    // `function (Request $request, Response $response, array $args)`
    let args = f.params.get(2).filter(|_| fw == "slim");
    body.args = args.and_then(|p| p.names.first().cloned());
    let mut s = Scan::new(sink, &body, &fw, methods, f);
    body.parameters(&mut s, f, &names);
    s.run(f);
    let mut taken = s.out;
    body.gather(&fw, &mut taken.request);
    // Reading the header by hand says less than a guard does.
    if logins.iter().any(|l| matches!(l, Login::Needs(_))) {
        taken.logins.clear();
    }
    fill(op, taken, logins);
    let good = |r: &crate::model::Reply| r.status.is_none_or(|s| s < 400);
    if !op.replies.iter().any(good) {
        op.replies.push(if fw == "slim" { empty(200) } else { unread(None) });
    }
    let doc = f.doc.as_deref().map(|d| d.split('@').next().unwrap_or("").trim());
    describe(op, doc);
}

/// An action of a Symfony controller.
fn action(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, methods: &[String], how: &Logins<'_>) {
    op.handler = f.title();
    let asks = ["IsGranted", "Security"];
    let class = f.owner.as_deref().and_then(|o| sink.p.decl(o, f.file));
    let in_doc = |doc: Option<&str>| doc.is_some_and(|d| d.contains("@IsGranted") || d.contains("@Security"));
    let stated = f.attr(&asks).is_some()
        || in_doc(f.doc.as_deref())
        || class.is_some_and(|d| d.attr(&asks).is_some() || in_doc(d.doc.as_deref()));
    let login = how.security.login(&op.path, stated);
    details(sink, op, f, methods, vec![login], &[]);
}

fn login(sink: &Sink<'_>, g: &Guard, how: &Logins<'_>) -> Login {
    if let Some(login) = laravel_login(&g.name, how.bearer) {
        return login;
    }
    let real = how.host.meaning(g);
    laravel_login(&real.name, how.bearer).unwrap_or_else(|| sink.login(&real))
}

/// The paths a Slim path stands for: what is in brackets may be left out.
fn unbracketed(path: &str) -> Vec<String> {
    let mut depth = 0;
    let mut out = Vec::new();
    let mut now = String::new();
    for c in path.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '[' if depth == 0 => {
                out.push(now.clone());
                continue;
            }
            ']' if depth == 0 => continue,
            _ => {}
        }
        now.push(c);
    }
    out.push(now);
    out
}

fn operation(sink: &mut Sink<'_>, hit: &Hit, how: &Logins<'_>) {
    let Some(whole) = sink.path_of(hit) else {
        return;
    };
    let route = &hit.route;
    let mut limits: Vec<(String, String)> = Vec::new();
    let mut free: Vec<String> = Vec::new();
    let mut guards = hit.guards.clone();
    if let Some(r) = route.extra.rec("route") {
        if let V::Map(all) = r.get("where") {
            limits.extend(all.iter().filter_map(|(k, v)| Some((k.text()?, v.text()?))));
        }
        if let V::Map(all) = r.get("defaults") {
            free.extend(all.iter().filter_map(|(k, _)| k.text()));
        }
        guards.extend(kept(r, "guards"));
    }
    let paths = match hit.fw {
        "slim" => unbracketed(&whole),
        "symfony" => {
            if let V::Fun(f, _) = &route.handler {
                let usual = f.params.iter().filter(|p| p.default.is_some());
                free.extend(usual.map(|p| p.name().trim_start_matches('$').to_owned()));
            }
            how.names.finished(&whole, &limits, &free)
        }
        _ => vec![tidy(&whole, &limits, &[])],
    };
    for path in paths {
        let path = if path.starts_with('/') { path } else { format!("/{path}") };
        place(sink, hit, how, &path, guards.clone());
    }
}

/// One path of a route.
fn place(sink: &mut Sink<'_>, hit: &Hit, how: &Logins<'_>, path: &str, mut guards: Vec<Guard>) {
    let route = &hit.route;
    let mut op = start(sink, hit.fw, route.file, route.line, path);
    op.host = host_of(&mut guards);
    if let Some(r) = route.extra.rec("route") {
        op.host = r.get("host").text().or(op.host);
    }
    if hit.loose {
        op.notes.push(
            "It was not seen where these routes are loaded, so a prefix may be missing.".to_owned(),
        );
    }
    match &route.handler {
        V::Fun(f, _) if hit.fw == "symfony" => action(sink, &mut op, f, &route.methods, how),
        V::Fun(f, _) => {
            op.handler = f.title();
            if hit.fw == "laravel" {
                guards.extend(own_guards(sink.p, f));
                guards = how.host.left(guards);
            }
            let logins = guards.iter().map(|g| login(sink, g, how)).collect();
            details(sink, &mut op, f, &route.methods, logins, &how.host.bound.borrow());
        }
        other => {
            let guards = how.host.left(guards);
            op.auth = combine(guards.iter().map(|g| login(sink, g, how)).collect());
            match other {
                V::Rec(r) if r.tag == "ready" => {
                    let what = r.get("what").text().unwrap_or_default();
                    op.replies = vec![ready(&what, &r.get("status"))];
                }
                V::Rec(r) => {
                    op.handler = r.get("name").text().unwrap_or_default();
                    unknown(&mut op);
                }
                _ => unknown(&mut op),
            }
        }
    }
    sink.add(&op, &route.methods);
}
