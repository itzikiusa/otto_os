//! PHP: Laravel and Lumen, Symfony, Slim, and any other code with routes of a
//! familiar shape.

mod attributes;
mod body;
mod eloquent;
mod files;
mod host;
mod items;
mod platform;
mod schema;
mod symfony;
#[cfg(test)]
mod tests;
mod xml;

use std::rc::Rc;

use self::body::{laravel_login, ready, PhpBody};
use self::eloquent::migration;
use self::host::{imported, own_guards, PhpHost, NO_METHOD};
use self::platform::{in_code, in_file, Offer, Setup};
use self::schema::Php;
use self::symfony::{
    configured, forms, imported as imported_here, pages, taken, tidy, Front, Listing, Names, Repo,
    Security,
};
use super::tokens::eval::{host_of, kept, Guard, Hit, Interp};
use super::tokens::generic;
use super::tokens::out::{
    add_hints, combine, describe, empty, placeholders, reply, template, text, unread, Login, Sink,
    Style, HTML,
};
use super::tokens::scan::{fill, Scan};
use super::tokens::syn::{Func, Program, E};
use super::tokens::value::V;
use super::{Found, LanguageReader, RepoFiles};
use crate::model::{Op, Request};
use crate::NeedsLook;

/// Words of a source that show which framework it uses.
const USED: &[(&str, &str)] = &[
    ("Slim", "Slim"),
    ("AbstractController", "Symfony"),
    ("RoutingConfigurator", "Symfony"),
    ("Lumen", "Lumen"),
    ("CodeIgniter", "CodeIgniter"),
    ("Cake", "CakePHP"),
    ("yii", "Yii"),
    ("Phalcon", "Phalcon"),
    ("Laminas", "Laminas"),
    ("FastRoute", "FastRoute"),
    ("register_rest_route", "WordPress"),
];

pub(crate) struct PhpReader;

/// Configuration next to the code, with the name of each file.
#[derive(Default)]
pub(crate) struct Settings {
    /// The YAML and XML files of the configuration.
    pub routes: Vec<(String, String)>,
    /// Files that say which classes are resources of API Platform.
    pub resources: Vec<(String, String)>,
    /// The packages of the program.
    pub composer: String,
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
        for rel in repo.sources(&["yaml", "yml", "xml"]) {
            let named = |name: &str| {
                rel.ends_with(&format!("{name}.yaml")) || rel.ends_with(&format!("{name}.yml"))
            };
            let config = rel.starts_with("config/") || rel.contains("/config/");
            if named("config/packages/security") || named("app/config/security") {
                settings.security = repo.text(rel);
            } else if config {
                let Some(text) = repo.text(rel) else { continue };
                let xml = rel.ends_with(".xml");
                if text.contains("ApiPlatform")
                    || rel.contains("/api_")
                    || (xml && text.contains("<resources"))
                {
                    settings.resources.push((rel.to_owned(), text.clone()));
                }
                if !xml || text.contains("<routes") {
                    settings.routes.push((rel.to_owned(), text));
                }
            }
        }
        settings.composer = repo.text("composer.json").unwrap_or_default();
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
        && ![
            "storage/",
            "bootstrap/cache/",
            "var/cache/",
            "database/migrations/",
            "lang/",
        ]
        .iter()
        .any(|dir| rel.starts_with(dir) || rel.contains(&format!("/{dir}")))
}

pub(crate) fn read_program(p: &Program, settings: &Settings) -> Found {
    let mut names = Names::default();
    for (rel, text) in &settings.routes {
        if !rel.ends_with(".xml") {
            names.read(text);
        }
    }
    let mut listing = Listing::default();
    let host = PhpHost::new(p);
    let mut lang = Php::default();
    for text in &settings.migrations {
        migration(text, &mut lang.tables);
    }
    lang.read_repositories(p);
    let mut sink = Sink::new(p, &lang);
    let mut it = Interp::new(p, &host);
    it.run();
    let repo = Repo {
        p,
        files: &settings.routes,
        names: &names,
    };
    host.rest(&mut it, &mut |imports| {
        let all = imported_here(p, imports);
        for one in &all {
            let bare = one.front.prefixes.is_empty();
            if !bare || !listing.reached.contains(&one.front.at) {
                taken(&repo, one.front.clone(), &one.dir, &mut listing);
            }
        }
        let known = listing.fronts.len();
        // What nothing else takes in is where the framework starts.
        for at in roots(&settings.routes) {
            if !listing.reached.contains(at) {
                let root = Front {
                    at: at.to_owned(),
                    ..Front::default()
                };
                configured(&repo, &root, &mut listing);
            }
        }
        (all, listing.fronts[known..].to_vec())
    });
    let how = Logins {
        host: &host,
        bearer: by_token(&mut it),
        security: settings
            .security
            .as_deref()
            .map(Security::read)
            .unwrap_or_default(),
        names,
    };
    for hit in it.hits() {
        operation(&mut sink, &hit, &how);
    }
    sink.looks_of(&it);
    let mut looks = Vec::new();
    let found = pages(p, &listing.fronts, &how.names, &mut |file, line, text| {
        looks.push((file, line, text))
    });
    for (file, line, text) in looks {
        sink.look(
            file,
            line,
            &text,
            "The path of this route is only known at run time.",
        );
    }
    for (file, line) in listing.unread {
        sink.found.needs_look.push(NeedsLook {
            file,
            line,
            text: String::new(),
            reason: "This entry is not well formed and could not be read.".to_owned(),
        });
    }
    for (file, line, text) in listing.looks {
        let reason = if text.starts_with('@') {
            "These routes come from a package."
        } else {
            "This file of routes takes itself in, or too many files stand between."
        };
        sink.found.needs_look.push(NeedsLook {
            file,
            line,
            text,
            reason: reason.to_owned(),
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
        let (class, name) = route
            .controller
            .split_once("::")
            .unwrap_or((&route.controller, "__invoke"));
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
    resources(&mut sink, settings, listing.platform);
    for raw in generic::find(p, &|file| imported(p, file).is_some()) {
        let mut op = start(&sink, "generic", raw.file, raw.line, &raw.path);
        op.handler.clone_from(&raw.name);
        match &raw.handler {
            Some(f) => details(&mut sink, &mut op, f, &raw.methods, Vec::new(), &[]),
            None => unknown(&mut op),
        }
        sink.add(&op, &raw.methods);
    }
    sink.nothing(USED);
    sink.found
}

/// The files of routes the framework reads by itself, those of the program
/// before those of its bundles and the outer ones first.
fn roots(files: &[(String, String)]) -> Vec<&str> {
    let named = |rel: &str| rel.contains("config/routes") || rel.contains("config/routing");
    // Those for developers and tests are not part of what is offered.
    let aside = |rel: &str| {
        let marks = [
            "routing_dev.",
            "routing_test.",
            "routes/dev/",
            "routes/test/",
        ];
        marks.iter().any(|m| rel.contains(m))
    };
    let mut all: Vec<&str> = files.iter().map(|(rel, _)| rel.as_str()).collect();
    all.retain(|rel| named(rel) && !aside(rel));
    all.sort_by_key(|rel| {
        let bundle = rel.contains("Resources/config/");
        (bundle, rel.matches('/').count(), *rel)
    });
    all
}

/// The routes of API Platform.
fn resources(sink: &mut Sink<'_>, settings: &Settings, mut fronts: Vec<Front>) {
    let p = sink.p;
    let after = |name: &str| {
        let rest = settings.composer.split_once(name)?.1;
        let digits = rest.trim_start_matches(|c: char| !c.is_ascii_digit());
        digits.chars().next()?.to_digit(10)
    };
    let version = after("\"api-platform/core\"")
        .or_else(|| after("\"api-platform/symfony\""))
        .or_else(|| after("\"api-platform/laravel\""));
    let old =
        (0..p.files.len()).any(|f| p.uses(f as u32, &["ApiPlatform\\Core", "ApiSubresource"]));
    if fronts.is_empty() && settings.composer.contains("api-platform/laravel") {
        fronts.push(Front::before("/api"));
    }
    let dashes = "path_segment_name_generator.dash";
    let setup = Setup {
        version: version.unwrap_or(if old { 2 } else { 4 }),
        dashes: settings
            .routes
            .iter()
            .any(|(_, text)| text.contains(dashes)),
        fronts,
    };
    let mut all = in_code(p, &setup);
    for (rel, text) in &settings.resources {
        all.extend(in_file(p, rel, text, &setup));
    }
    for one in all {
        offered(sink, &one);
    }
}

/// The operation of one route of a resource. What it sends depends on groups
/// and formats, so only the statuses are stated.
fn offered(sink: &mut Sink<'_>, one: &Offer) {
    let mut op = start(sink, "symfony", 0, one.line, &one.path);
    op.file.clone_from(&one.file);
    op.handler.clone_from(&one.class);
    op.tags = vec![one.class.clone()];
    if matches!(one.method, "POST" | "PUT" | "PATCH") {
        op.request = Request::Unknown;
    }
    op.replies = vec![match one.method {
        "DELETE" => empty(204),
        "POST" => unread(Some(201)),
        _ => unread(Some(200)),
    }];
    if one.method != "POST" && !one.many {
        op.replies.push(empty(404));
    }
    sink.add(&op, &[one.method.to_owned()]);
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
        op.replies.push(if fw == "slim" {
            empty(200)
        } else {
            unread(None)
        });
    }
    let doc = f
        .doc
        .as_deref()
        .map(|d| d.split('@').next().unwrap_or("").trim());
    describe(op, doc);
}

/// An action of a Symfony controller.
fn action(sink: &mut Sink<'_>, op: &mut Op, f: &Rc<Func>, methods: &[String], how: &Logins<'_>) {
    op.handler = f.title();
    let asks = ["IsGranted", "Security"];
    let class = f.owner.as_deref().and_then(|o| sink.p.decl(o, f.file));
    let in_doc = |doc: Option<&str>| {
        doc.is_some_and(|d| d.contains("@IsGranted") || d.contains("@Security"))
    };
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

/// The paths a Slim path stands for: what is in brackets may be left out. Slim 2
/// had round ones: `/pens(/:id)`.
fn unbracketed(path: &str) -> Vec<String> {
    let mut depth = 0;
    let mut out = Vec::new();
    let mut now = String::new();
    for c in path.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '[' | '(' if depth == 0 => {
                out.push(now.clone());
                continue;
            }
            ']' | ')' if depth == 0 => continue,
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
        // Lumen writes parts that may be left out as Slim does.
        _ => unbracketed(&whole)
            .iter()
            .flat_map(|path| forms(tidy(path, &limits, &[])))
            .collect(),
    };
    for path in paths {
        let path = if path.starts_with('/') {
            path
        } else {
            format!("/{path}")
        };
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
            details(
                sink,
                &mut op,
                f,
                &route.methods,
                logins,
                &how.host.bound.borrow(),
            );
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
    let via = route.extra.rec("route").map(|r| r.get("methods").items());
    let via: Vec<String> = via.iter().flatten().filter_map(V::text).collect();
    let mut methods = if via.is_empty() {
        route.methods.clone()
    } else {
        via
    };
    if methods.iter().any(|m| m == NO_METHOD) {
        let why = "The methods of this route are only known at run time.";
        sink.look(route.file, route.line, &op.path, why);
        methods.retain(|m| m != NO_METHOD);
        if methods.is_empty() {
            return;
        }
    }
    sink.add(&op, &methods);
}
