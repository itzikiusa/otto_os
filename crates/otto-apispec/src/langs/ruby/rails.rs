//! Rails: `config/routes.rb` with its resources, scopes and concerns, and the
//! controllers behind it.

mod devise;

use std::collections::HashMap;
use std::rc::Rc;

use super::parse::{ask, block_of, dotted, labelled, plain, Class, Ruby};
use super::routes::{
    code, each, labels, optional, pattern, patterns, text, texts, under, verb, Mount, Route,
    Routes, RUN_TIME,
};
use super::schema::{camel, snake};
use crate::langs::tokens::out::text as words;
use crate::langs::tokens::out::{reply, Locals, Login, Sink, HTML, TOO_DEEP};
use crate::langs::tokens::syn::{walk_all, Arg, Ex, Func, E, X};
use crate::model::Scheme;

/// The resource around a place in the routes.
#[derive(Clone)]
struct Around {
    collection: String,
    member: String,
}

/// Where in the routes a line stands.
#[derive(Clone, Default)]
struct Ctx {
    path: String,
    /// The path without the resources around, where shallow ones start.
    base: String,
    module: String,
    controller: Option<String>,
    only: Option<Vec<String>>,
    except: Vec<String>,
    hints: Vec<(String, String)>,
    shallow: bool,
    around: Option<Around>,
    /// Directly in `member`, `collection` or a single resource, where the usual
    /// actions add nothing to the path.
    direct: bool,
    logins: Vec<Login>,
    host: Option<String>,
    /// Other words for `new` and `edit`.
    names: Vec<(String, String)>,
    /// The path has to end in a format.
    format: bool,
    l: Locals,
}

/// What a route leads to.
enum To {
    Action(String, String),
    Redirect(i64),
    Code(Rc<Func>),
    /// An application of its own or something not known.
    Other(String),
}

pub(super) struct Rails<'r> {
    r: &'r Ruby,
    /// The application has no pages, so no forms for new things.
    api: bool,
    concerns: HashMap<String, Rc<Func>>,
    pub out: Routes,
    /// Applications mounted below a path.
    pub mounts: Vec<Mount>,
    depth: u32,
    /// Modules whose methods the routes may call.
    helpers: Vec<String>,
    /// Files and concerns that are being read now.
    open: Vec<String>,
}

/// Controller, action, methods and path.
const DOORKEEPER: &[(&str, &str, &str, &str)] = &[
    ("authorizations", "native", "GET", "authorize/native"),
    ("authorizations", "new", "GET", "authorize"),
    ("authorizations", "create", "POST", "authorize"),
    ("authorizations", "destroy", "DELETE", "authorize"),
    ("tokens", "create", "POST", "token"),
    ("tokens", "revoke", "POST", "revoke"),
    ("tokens", "introspect", "POST", "introspect"),
    ("applications", "index", "GET", "applications"),
    ("applications", "create", "POST", "applications"),
    ("applications", "new", "GET", "applications/new"),
    ("applications", "edit", "GET", "applications/:id/edit"),
    ("applications", "show", "GET", "applications/:id"),
    ("applications", "update", "PATCH|PUT", "applications/:id"),
    ("applications", "destroy", "DELETE", "applications/:id"),
    (
        "authorized_applications",
        "index",
        "GET",
        "authorized_applications",
    ),
    (
        "authorized_applications",
        "destroy",
        "DELETE",
        "authorized_applications/:id",
    ),
    ("token_info", "show", "GET", "token/info"),
];

const SKIP: &str = "The routes of this library are not in the repository.";

impl<'r> Rails<'r> {
    pub fn new(r: &'r Ruby) -> Self {
        let mut api = false;
        for c in &r.classes {
            walk_all(&c.body, &mut |x| {
                if let E::Assign(to, v) = &x.e {
                    let about = dotted(to).is_some_and(|p| p.ends_with(".api_only"));
                    api |= about && matches!(v.e, E::Bool(true));
                }
            });
        }
        Self {
            r,
            api,
            concerns: HashMap::new(),
            out: Routes::default(),
            mounts: Vec::new(),
            depth: 0,
            helpers: Vec::new(),
            open: Vec::new(),
        }
    }

    /// Every `routes.draw` of the program.
    pub fn run(&mut self) {
        let r = self.r;
        let mut engines: Vec<(String, std::ops::Range<usize>)> = Vec::new();
        for (file, x) in &r.p.top {
            let Some((Some(on), "draw", args)) = ask(x) else {
                continue;
            };
            let (Some(path), Some(f)) = (on.path(), block_of(args)) else {
                continue;
            };
            if !path.ends_with("routes") {
                continue;
            }
            // The routes of an engine are mounted where its class is.
            let engine = path
                .strip_suffix(".routes")
                .filter(|p| p.ends_with("Engine"));
            let ctx = Ctx {
                module: engine.and_then(|e| self.isolated(e)).unwrap_or_default(),
                l: Locals {
                    file: *file,
                    ..Locals::default()
                },
                ..Ctx::default()
            };
            let from = self.out.all.len();
            self.block(&f.body(), &ctx);
            if let Some(engine) = engine {
                engines.push((engine.to_owned(), from..self.out.all.len()));
            }
        }
        for (engine, own) in engines {
            let at = self
                .mounts
                .iter()
                .find(|m| m.class == engine)
                .map(|m| m.at.clone());
            for route in &mut self.out.all[own] {
                route.path = under(at.as_deref().unwrap_or(""), &route.path);
            }
        }
    }

    /// `isolate_namespace Shop`: where the controllers of an engine are.
    fn isolated(&self, engine: &str) -> Option<String> {
        let class = self.r.class(engine, "")?;
        class.body.iter().find_map(|x| match ask(x) {
            Some((None, "isolate_namespace", args)) => {
                let path = plain(args).next()?.path()?;
                Some(path.split('.').map(snake).collect::<Vec<_>>().join("/"))
            }
            _ => None,
        })
    }

    /// `subdomain: 'shop'` and `host: 'shop.example'`.
    fn host_in<'a>(&self, all: impl Iterator<Item = (&'a str, &'a X)>, ctx: &mut Ctx) {
        for (name, x) in all {
            let Some(given) = text(self.r, x, &ctx.l).filter(|t| !t.is_empty()) else {
                continue;
            };
            match name {
                "subdomain" => ctx.host = Some(format!("{given}.{{domain}}")),
                "host" | "domain" => ctx.host = Some(given),
                _ => {}
            }
        }
    }

    /// Options any part of the routes may have.
    fn options(&self, args: &[Arg], ctx: &mut Ctx) {
        if let Some(E::Map(all)) = labelled(args, "constraints").map(|x| &x.e) {
            let own = all.iter().filter_map(|(k, v)| match &k.e {
                E::Str(name) => Some((&**name, v)),
                _ => None,
            });
            self.host_in(own, ctx);
        }
        if let Some(E::Map(all)) = labelled(args, "path_names").map(|x| &x.e) {
            for (k, v) in all {
                if let (Some(k), Some(v)) = (text(self.r, k, &ctx.l), text(self.r, v, &ctx.l)) {
                    ctx.names.insert(0, (k, v));
                }
            }
        }
        if let Some(E::Bool(on)) = labelled(args, "format").map(|x| &x.e) {
            ctx.format = *on;
        }
        ctx.hints.extend(self.limits(args));
    }

    fn block(&mut self, body: &[X], ctx: &Ctx) {
        if self.depth > 30 {
            if let Some(x) = body.first() {
                self.out.look(ctx.l.file, x, TOO_DEEP);
            }
            return;
        }
        self.depth += 1;
        let mut ctx = ctx.clone();
        for x in body {
            if let E::Assign(to, v) = &x.e {
                if let E::Name(parts, _) = &to.e {
                    let v = (None, Some(Rc::clone(v)));
                    ctx.l.vars.insert(Rc::clone(&parts[0]), v);
                }
                continue;
            }
            self.line(x, &ctx);
        }
        self.depth -= 1;
    }

    fn line(&mut self, x: &X, ctx: &Ctx) {
        let r = self.r;
        match &x.e {
            E::Branch(_, arms) => {
                for arm in arms {
                    self.block(&arm.body, ctx);
                }
                return;
            }
            E::Block(all) => return self.block(all, ctx),
            _ => {}
        }
        let looped = each(r, x, &ctx.l, &mut |f, l| {
            let inner = Ctx {
                l: l.clone(),
                ..ctx.clone()
            };
            self.block(&f.body(), &inner);
        });
        if looped {
            return;
        }
        let Some((on, name, args)) = ask(x) else {
            return;
        };
        let spread = self.spread(args, ctx);
        let args = spread.as_deref().unwrap_or(args);
        let inside = |s: &mut Self, ctx: &Ctx| {
            if let Some(f) = block_of(args) {
                s.block(&f.body(), ctx);
            }
        };
        match name {
            "get" | "post" | "put" | "patch" | "delete" | "options" | "match" => {
                self.verb(x, name, args, ctx);
            }
            "root" => self.root(x, args, ctx),
            "resources" | "resource" => self.resources(x, name == "resources", args, ctx),
            "namespace" | "scope" => {
                let inner = self.scope(x, name == "namespace", args, ctx);
                if let Some(inner) = inner {
                    inside(self, &inner);
                }
            }
            "controller" => {
                let mut inner = ctx.clone();
                inner.controller = plain(args).next().and_then(|x| text(r, x, &ctx.l));
                inside(self, &inner);
            }
            "member" | "collection" | "new" => {
                let mut inner = ctx.clone();
                inner.direct = ctx.around.is_some();
                if let Some(a) = &ctx.around {
                    inner.path = match name {
                        "member" => a.member.clone(),
                        "new" => under(&a.collection, "new"),
                        _ => a.collection.clone(),
                    };
                }
                inside(self, &inner);
            }
            "constraints" => {
                let mut inner = ctx.clone();
                inner.hints.extend(patterns(labels(args)));
                self.host_in(labels(args), &mut inner);
                for x in plain(args) {
                    if let E::Map(all) = &x.e {
                        let own = all.iter().filter_map(|(k, v)| match &k.e {
                            E::Str(name) => Some((&**name, v)),
                            _ => None,
                        });
                        self.host_in(own, &mut inner);
                    }
                }
                inside(self, &inner);
            }
            "shallow" => {
                let inner = Ctx {
                    shallow: true,
                    ..ctx.clone()
                };
                inside(self, &inner);
            }
            "authenticate" | "authenticated" => {
                let mut inner = ctx.clone();
                inner.logins.push(Login::Unclear);
                inside(self, &inner);
            }
            "concern" => {
                let named = plain(args).next().and_then(|x| text(r, x, &ctx.l));
                if let (Some(name), Some(f)) = (named, block_of(args)) {
                    self.concerns.insert(name, Rc::clone(f));
                }
            }
            "concerns" => {
                let names = plain(args)
                    .flat_map(|x| texts(r, x, &ctx.l))
                    .collect::<Vec<_>>();
                self.concerned(&names, args, ctx);
            }
            "draw" => self.other_file(x, args, ctx),
            "mount" => self.mount(x, args, ctx),
            "with_options" => {
                if let Some(inner) = self.scope(x, false, args, ctx) {
                    inside(self, &inner);
                }
            }
            // A module with routes: `def self.extended(router)`.
            "extend" => {
                for m in plain(args).filter_map(|x| x.path()) {
                    let Some(class) = r.class(&m, "").map(|c| c.name.clone()) else {
                        continue;
                    };
                    self.helpers.push(class.clone());
                    if let Some(f) = r.method(&class, "extended").cloned() {
                        let mut inner = ctx.clone();
                        inner.l.file = f.file;
                        self.once(format!("module {class}"), &f.body(), &inner);
                    }
                }
            }
            "use_doorkeeper" => self.doorkeeper(x, args, ctx),
            "direct" | "resolve" | "devise_scope" | "defaults" | "unauthenticated" | "as"
            | "nested" => inside(self, ctx),
            "devise_for" => self.devise(x, args, ctx),
            // `use_doorkeeper`, `mount_devise_token_auth_for 'User'`
            _ if r.p.named(name).next().is_none()
                && (name.ends_with("_routes")
                    || ["use_", "mount_", "devise_"]
                        .iter()
                        .any(|s| name.starts_with(s))) =>
            {
                self.out.look(ctx.l.file, x, SKIP);
                inside(self, ctx);
            }
            _ => {
                // A function of the file itself, or one of a gem with a block.
                let near = |f: &&Rc<Func>| {
                    let owner = f.owner.as_deref().unwrap_or("");
                    f.file == ctx.l.file
                        || owner.ends_with("Mapper")
                        || self.helpers.iter().any(|h| h == owner)
                };
                let own = r.p.named(name).find(near).cloned();
                match own {
                    None if on.is_none()
                        && block_of(args).is_none()
                        && (!args.is_empty() || name.ends_with("_routes")) =>
                    {
                        let plain = ["require", "require_relative", "raise", "puts", "include"];
                        if !plain.contains(&name) && !name.ends_with('?') {
                            let why = "What this helper adds to the routes is not known.";
                            self.out.look(ctx.l.file, x, why);
                        }
                    }
                    Some(f) => {
                        let mut inner = ctx.clone();
                        inner.l.file = f.file;
                        for (prm, v) in f.params.iter().zip(plain(args)) {
                            let v = (None, Some(Rc::clone(v)));
                            inner.l.vars.insert(Rc::from(prm.name()), v);
                        }
                        self.block(&f.body(), &inner);
                    }
                    None => inside(self, ctx),
                }
            }
        }
    }

    fn concerned(&mut self, names: &[String], args: &[Arg], ctx: &Ctx) {
        for name in names {
            if let Some(f) = self.concerns.get(name).cloned() {
                let mut inner = ctx.clone();
                // `concern :noted do |options|` gets what stands behind its name.
                if let Some(prm) = f.params.first() {
                    let line = f.line;
                    let own = labels(args).filter(|(k, _)| *k != "do");
                    let own = own.map(|(k, v)| {
                        let k = Rc::new(Ex {
                            e: E::Str(Rc::from(k)),
                            line,
                        });
                        (k, Rc::clone(v))
                    });
                    let all = Rc::new(Ex {
                        e: E::Map(own.collect()),
                        line,
                    });
                    let name = Rc::from(prm.name());
                    inner.l.vars.insert(name, (None, Some(all)));
                }
                self.once(format!("concern {name}"), &f.body(), &inner);
            }
        }
    }

    /// The arguments with the options a variable holds: `resources :notes, options`.
    fn spread(&self, args: &[Arg], ctx: &Ctx) -> Option<Vec<Arg>> {
        let held = |a: &Arg| {
            let x = match &a.v.e {
                E::Other(all) if all.len() == 1 => &all[0],
                _ => &a.v,
            };
            let E::Name(parts, _) = &x.e else { return None };
            let (_, v) = ctx.l.vars.get(parts.first()?)?;
            match &v.as_ref()?.e {
                E::Map(all) if parts.len() == 1 && a.label.is_none() => Some(all.clone()),
                _ => None,
            }
        };
        if !args.iter().any(|a| held(a).is_some()) {
            return None;
        }
        let mut out = Vec::new();
        for a in args {
            let Some(all) = held(a) else {
                out.push(a.clone());
                continue;
            };
            out.extend(all.iter().filter_map(|(k, v)| match &k.e {
                E::Str(k) => Some(Arg {
                    label: Some(Rc::clone(k)),
                    v: Rc::clone(v),
                }),
                _ => None,
            }));
        }
        Some(out)
    }

    /// The pages of Doorkeeper, as its own mapper makes them.
    fn doorkeeper(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let mut at = labelled(args, "scope").and_then(|x| text(r, x, &ctx.l));
        let mut skipped: Vec<String> = Vec::new();
        for x in block_of(args).iter().flat_map(|f| f.body().to_vec()) {
            match ask(&x) {
                Some((_, "skip_controllers", args)) => {
                    skipped.extend(plain(args).flat_map(|x| texts(r, x, &ctx.l)));
                }
                Some((_, "scope", args)) => {
                    at = plain(args).next().and_then(|x| text(r, x, &ctx.l));
                }
                _ => {}
            }
        }
        let base = under(&ctx.path, at.as_deref().unwrap_or("oauth"));
        for (controller, action, method, path) in DOORKEEPER {
            if !skipped.iter().any(|s| s == controller) {
                let methods = method.split('|').map(str::to_owned).collect();
                let to = To::Action(format!("/doorkeeper/{controller}"), (*action).to_owned());
                self.add(x, methods, &under(&base, path), to, ctx);
            }
        }
    }

    /// `draw(:admin)` reads `config/routes/admin.rb`.
    fn other_file(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let name = plain(args).next().and_then(|x| text(r, x, &ctx.l));
        let rel = name.map(|n| format!("routes/{n}.rb"));
        let file = rel.and_then(|rel| r.p.files.iter().position(|f| f.rel.ends_with(&rel)));
        let Some(file) = file else {
            self.out
                .look(ctx.l.file, x, "The file with these routes was not found.");
            return;
        };
        let mut inner = ctx.clone();
        inner.l.file = file as u32;
        let body: Vec<X> =
            r.p.top
                .iter()
                .filter(|(f, _)| *f == inner.l.file)
                .map(|(_, x)| Rc::clone(x))
                .collect();
        self.once(format!("file {file}"), &body, &inner);
    }

    /// Read lines that may ask for themselves again.
    fn once(&mut self, name: String, body: &[X], ctx: &Ctx) {
        if self.open.contains(&name) {
            if let Some(x) = body.first() {
                self.out
                    .look(ctx.l.file, x, "These routes contain themselves.");
            }
            return;
        }
        self.open.push(name);
        self.block(body, ctx);
        self.open.pop();
    }

    fn mount(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let pair = plain(args).find_map(|x| match &x.e {
            E::Map(all) => all.first().cloned(),
            _ => None,
        });
        let (app, at) = match pair {
            Some((app, at)) => (Some(app), text(r, &at, &ctx.l)),
            None => {
                let at = labelled(args, "at").and_then(|x| text(r, x, &ctx.l));
                (plain(args).next().cloned(), at)
            }
        };
        // Some lines of code are an application too; it answers every method.
        let lines = app.as_ref().and_then(|x| code(r, x, &ctx.l));
        if let (Some(f), Some(at)) = (lines, &at) {
            self.add(x, Vec::new(), &under(&ctx.path, at), To::Code(f), ctx);
            return;
        }
        let name = app.as_ref().and_then(|x| match ask(x) {
            Some((Some(on), ..)) => on.path(),
            _ => x.path(),
        });
        let class = name
            .as_ref()
            .and_then(|n| r.class(n, ""))
            .map(|c| c.name.clone());
        match (class, at) {
            (Some(class), Some(at)) => self.mounts.push(Mount {
                class,
                at: under(&ctx.path, &at),
                guards: Vec::new(),
            }),
            _ => self.out.look(
                ctx.l.file,
                x,
                "The routes of the application mounted here are not known.",
            ),
        }
    }

    fn scope(&mut self, x: &X, namespace: bool, args: &[Arg], ctx: &Ctx) -> Option<Ctx> {
        let r = self.r;
        let mut inner = ctx.clone();
        inner.direct = false;
        let mut all = Vec::new();
        for x in plain(args) {
            if let E::Map(_) = x.e {
                continue;
            }
            all.push(text(r, x, &ctx.l));
        }
        let named = all.first().cloned().flatten();
        if let Some(x) = labelled(args, "path") {
            // `path: nil` adds nothing.
            all = if matches!(x.e, E::Null) {
                Vec::new()
            } else {
                vec![text(r, x, &ctx.l)]
            };
        }
        let mut module = labelled(args, "module").and_then(|x| text(r, x, &ctx.l));
        if namespace && labelled(args, "module").is_none() {
            module = named;
        }
        let Some(parts) = all.into_iter().collect::<Option<Vec<String>>>() else {
            self.out.look(ctx.l.file, x, RUN_TIME);
            return None;
        };
        for part in parts {
            inner.path = under(&inner.path, &part);
            if ctx.around.is_none() {
                inner.base = under(&inner.base, &part);
            }
        }
        if let Some(module) = module {
            inner.module = under(&inner.module, &module)
                .trim_start_matches('/')
                .to_owned();
        }
        if let Some(c) = labelled(args, "controller").and_then(|x| text(r, x, &ctx.l)) {
            inner.controller = Some(c);
        }
        if let Some(only) = labelled(args, "only") {
            inner.only = Some(texts(r, only, &ctx.l));
        }
        if let Some(except) = labelled(args, "except") {
            inner.except = texts(r, except, &ctx.l);
        }
        inner.shallow |= matches!(labelled(args, "shallow").map(|x| &x.e), Some(E::Bool(true)));
        self.options(args, &mut inner);
        Some(inner)
    }

    /// The patterns in `id: /\d+/` and in `constraints: { id: /\d+/ }`.
    fn limits(&self, args: &[Arg]) -> Vec<(String, String)> {
        let mut out = patterns(labels(args));
        if let Some(E::Map(all)) = labelled(args, "constraints").map(|x| &x.e) {
            out.extend(all.iter().filter_map(|(k, v)| match &k.e {
                E::Str(name) => Some((name.to_string(), pattern(v)?)),
                _ => None,
            }));
        }
        out
    }

    fn resources(&mut self, x: &X, many: bool, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let said = |label: &str| labelled(args, label).and_then(|x| text(r, x, &ctx.l));
        for name in plain(args) {
            for name in texts(r, name, &ctx.l) {
                let segment = said("path").unwrap_or_else(|| name.clone());
                let param = said("param").unwrap_or_else(|| "id".to_owned());
                let controller = said("controller").unwrap_or_else(|| {
                    if many {
                        name.clone()
                    } else {
                        r.plural(&name)
                    }
                });
                let mut inner = ctx.clone();
                inner.shallow |=
                    matches!(labelled(args, "shallow").map(|x| &x.e), Some(E::Bool(true)));
                if let Some(module) = said("module") {
                    inner.module = under(&inner.module, &module)
                        .trim_start_matches('/')
                        .to_owned();
                }
                let collection = under(&ctx.path, &segment);
                // A shallow member does without the path of its parents.
                let own = if inner.shallow && ctx.around.is_some() {
                    under(&ctx.base, &segment)
                } else {
                    collection.clone()
                };
                let below = format!("{}_{param}", r.singular(&name));
                let member = if many {
                    under(&own, &format!(":{param}"))
                } else {
                    own.clone()
                };
                let mut limits = self.limits(args);
                if let Some((_, p)) = limits.iter().find(|(n, _)| *n == param).cloned() {
                    limits.push((below.clone(), p));
                }
                self.options(args, &mut inner);
                inner.hints.extend(limits);
                inner.controller = Some(controller.clone());
                let place = Around {
                    collection,
                    member: member.clone(),
                };
                let kept = self.kept(many, args, ctx);
                for (action, methods, path) in Self::actions(many, &place, &inner.names) {
                    if kept.iter().any(|k| k == action) {
                        let methods = methods.iter().map(|m| (*m).to_owned()).collect();
                        let to = To::Action(controller.clone(), action.to_owned());
                        self.add(x, methods, &path, to, &inner);
                    }
                }
                inner.path = if many {
                    under(&own, &format!(":{below}"))
                } else {
                    member
                };
                inner.around = Some(place);
                inner.direct = !many;
                if let Some(names) = labelled(args, "concerns") {
                    let names = texts(r, names, &ctx.l);
                    self.concerned(&names, &[], &inner);
                }
                if let Some(f) = block_of(args) {
                    self.block(&f.body(), &inner);
                }
            }
        }
    }

    fn actions(
        many: bool,
        at: &Around,
        names: &[(String, String)],
    ) -> Vec<(&'static str, &'static [&'static str], String)> {
        let word = |usual: &'static str| {
            names
                .iter()
                .find(|(k, _)| k == usual)
                .map_or(usual, |(_, v)| v.as_str())
                .to_owned()
        };
        let mut out: Vec<(&'static str, &'static [&'static str], String)> = Vec::new();
        if many {
            out.push(("index", &["GET"], at.collection.clone()));
        }
        out.push(("create", &["POST"], at.collection.clone()));
        out.push(("new", &["GET"], under(&at.collection, &word("new"))));
        out.push(("edit", &["GET"], under(&at.member, &word("edit"))));
        out.push(("show", &["GET"], at.member.clone()));
        out.push(("update", &["PATCH", "PUT"], at.member.clone()));
        out.push(("destroy", &["DELETE"], at.member.clone()));
        out
    }

    /// The actions a resource keeps.
    fn kept(&self, many: bool, args: &[Arg], ctx: &Ctx) -> Vec<String> {
        let mut all = vec!["create", "show", "update", "destroy"];
        if many {
            all.push("index");
        }
        if !self.api {
            all.extend(["new", "edit"]);
        }
        let mut all: Vec<String> = all.into_iter().map(str::to_owned).collect();
        let only = labelled(args, "only").map(|x| texts(self.r, x, &ctx.l));
        let except = labelled(args, "except").map(|x| texts(self.r, x, &ctx.l));
        if let Some(only) = only
            .as_ref()
            .or(ctx.only.as_ref().filter(|_| except.is_none()))
        {
            all.retain(|a| only.contains(a));
        }
        let except = except.unwrap_or_else(|| ctx.except.clone());
        all.retain(|a| only.is_some() || !except.contains(a));
        all
    }

    fn root(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let to = labelled(args, "to").or_else(|| plain(args).next());
        let to = self.target(to, "", args, ctx);
        let path = if ctx.path.is_empty() {
            "/".to_owned()
        } else {
            ctx.path.clone()
        };
        self.add(x, vec!["GET".to_owned()], &path, to, ctx);
    }

    fn verb(&mut self, x: &X, name: &str, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let methods: Vec<String> = match verb(name) {
            Some(m) => vec![m.to_owned()],
            None => {
                let via = labelled(args, "via")
                    .map(|x| texts(r, x, &ctx.l))
                    .unwrap_or_default();
                let all = via.iter().any(|v| v == "all");
                let methods = via.iter().map(|m| m.to_uppercase());
                if all {
                    Vec::new()
                } else {
                    methods.collect()
                }
            }
        };
        let mut base = ctx.path.clone();
        let direct = ctx.direct || (ctx.around.is_some() && labelled(args, "on").is_some());
        if let (Some(on), Some(a)) = (labelled(args, "on"), &ctx.around) {
            base = match text(r, on, &ctx.l).as_deref() {
                Some("member") => a.member.clone(),
                Some("new") => under(&a.collection, "new"),
                _ => a.collection.clone(),
            };
        }
        let mut inner = ctx.clone();
        self.options(args, &mut inner);
        let paths: Vec<(X, Option<X>)> = plain(args)
            .flat_map(|x| match &x.e {
                E::Map(all) => all
                    .iter()
                    .map(|(k, v)| (Rc::clone(k), Some(Rc::clone(v))))
                    .collect(),
                _ => vec![(Rc::clone(x), None)],
            })
            .collect();
        for (path, to) in paths {
            let Some(own) = text(r, &path, &ctx.l) else {
                self.out.look(ctx.l.file, x, RUN_TIME);
                continue;
            };
            let to = to.as_ref().or_else(|| labelled(args, "to"));
            let to = self.target(to, &own, args, &inner);
            let given = labelled(args, "path").and_then(|x| text(r, x, &ctx.l));
            let usual = ["index", "create", "new", "show", "update", "destroy"];
            let last = match given.as_deref() {
                Some(given) => given,
                None if direct && usual.contains(&&*own) => "",
                None => &own,
            };
            self.add(x, methods.clone(), &under(&base, last), to, &inner);
        }
    }

    fn target(&self, to: Option<&X>, path: &str, args: &[Arg], ctx: &Ctx) -> To {
        let said = |label: &str| labelled(args, label).and_then(|x| text(self.r, x, &ctx.l));
        let controller = said("controller").or_else(|| ctx.controller.clone());
        if let Some(x) = to {
            if let Some(s) = text(self.r, x, &ctx.l) {
                return match s.split_once('#') {
                    Some((c, a)) => {
                        let c = if c.is_empty() {
                            controller.unwrap_or_default()
                        } else {
                            c.to_owned()
                        };
                        To::Action(c, a.to_owned())
                    }
                    None => To::Action(controller.unwrap_or_default(), s),
                };
            }
            if let E::Fun(f) = &x.e {
                return To::Code(Rc::clone(f));
            }
            if let Some((None, "redirect", args)) = ask(x) {
                let status = match labelled(args, "status").map(|x| &x.e) {
                    Some(E::Num(n)) => *n,
                    _ => 301,
                };
                return To::Redirect(status);
            }
            // `PostsController.action(:index)`
            if let Some((Some(on), "action", args)) = ask(x) {
                let action = plain(args).next().and_then(|x| text(self.r, x, &ctx.l));
                if let (Some(class), Some(action)) = (on.path(), action) {
                    return To::Action(format!("/{class}"), action);
                }
            }
            return To::Other(x.path().unwrap_or_default());
        }
        let action = said("action");
        let clean = path
            .split(['(', ':', '*'])
            .next()
            .unwrap_or("")
            .trim_matches('/')
            .replace('-', "_");
        match (controller, action, clean.rsplit_once('/')) {
            (Some(c), Some(a), _) => To::Action(c, a),
            (_, None, Some((c, a))) => To::Action(c.to_owned(), a.to_owned()),
            (Some(c), None, None) => To::Action(c, clean),
            (None, Some(a), _) => To::Action(clean, a),
            (None, None, None) => To::Other(clean),
        }
    }

    fn add(&mut self, x: &X, methods: Vec<String>, path: &str, to: To, ctx: &Ctx) {
        let mut route = Route {
            fw: "rails",
            methods,
            file: ctx.l.file,
            line: x.line,
            hints: ctx.hints.clone(),
            logins: ctx.logins.clone(),
            host: ctx.host.clone(),
            parsed: true,
            json: self.api,
            ..Route::default()
        };
        match to {
            To::Redirect(status) => route.replies.push(reply(status, HTML, words())),
            To::Code(f) => {
                route.handler = Some(f);
                route.vars = ctx.l.clone();
            }
            To::Other(name) => route.name = name,
            To::Action(controller, action) => {
                let class = match controller.strip_prefix('/') {
                    Some(c) => camel(c),
                    None => camel(under(&ctx.module, &controller).trim_start_matches('/')),
                };
                let class = class.trim_end_matches("Controller");
                route.name = format!("{class}Controller#{action}").replace('.', "::");
            }
        }
        for path in optional(path) {
            route.path = if path.is_empty() {
                "/".to_owned()
            } else {
                path
            };
            if ctx.format {
                route.path.push_str(".:format");
            }
            self.out.all.push(route.clone());
        }
    }
}

/// A step in front of the actions of a controller.
struct Step {
    name: String,
    f: Option<Rc<Func>>,
}

/// The controller and the action a handler such as `Admin::PostsController#show`
/// names. Words such as `API` are written in several ways.
fn controller<'r>(r: &'r Ruby, name: &str) -> Option<&'r Rc<Class>> {
    let full = name.replace("::", ".");
    let lower = full.to_ascii_lowercase();
    let found = r.classes.iter().find(|c| c.name == full);
    found.or_else(|| {
        r.classes
            .iter()
            .find(|c| c.name.to_ascii_lowercase() == lower)
    })
}

/// Fill in what the controller says about a route.
pub(super) fn attach(r: &Ruby, sink: &Sink<'_>, route: &mut Route) {
    let name = route.name.clone();
    let Some((class, action)) = name.split_once('#') else {
        return;
    };
    let Some(class) = controller(r, class) else {
        return;
    };
    route.handler = r.method(&class.name, action).cloned();
    for step in steps(r, &class.name, action) {
        let known = match step.name.as_str() {
            "doorkeeper_authorize!" => Some(Login::Needs(vec![Scheme::Bearer])),
            "http_basic_authenticate_with" => Some(Login::Needs(vec![Scheme::Basic])),
            _ => None,
        };
        let login = known.unwrap_or_else(|| match &step.f {
            Some(f) => sink.login_in(&step.name, &[&f.src]),
            None => sink.login_in(&step.name, &[]),
        });
        route.logins.push(login);
        route.before.extend(step.f);
    }
}

/// What runs before an action: the steps of the parents first.
fn steps(r: &Ruby, class: &str, action: &str) -> Vec<Step> {
    let mut chain: Vec<String> = Vec::new();
    let mut next = Some(class.to_owned());
    while let Some(name) = next.take().filter(|_| chain.len() < 10) {
        let parent = r.parts(&name).find_map(|c| c.parent.clone());
        next = parent
            .and_then(|p| r.class(&p, &name))
            .map(|c| c.name.clone());
        next = next.filter(|n| !chain.contains(n) && *n != name);
        chain.push(name);
    }
    let mut out = Vec::new();
    for name in chain.iter().rev() {
        for part in r.parts(name) {
            read_steps(r, class, &part.name, &part.body, action, &mut out, 0);
        }
    }
    out
}

fn read_steps(
    r: &Ruby,
    class: &str,
    around: &str,
    body: &[X],
    action: &str,
    out: &mut Vec<Step>,
    depth: u8,
) {
    if depth > 4 {
        return;
    }
    let l = Locals::default();
    for x in body {
        let Some((None, name, args)) = ask(x) else {
            continue;
        };
        let on = |label: &str| labelled(args, label).map(|x| texts(r, x, &l));
        let meant = on("only").is_none_or(|all| all.iter().any(|a| a == action))
            && !on("except").is_some_and(|all| all.iter().any(|a| a == action));
        match name {
            "include" => {
                for m in plain(args).filter_map(|x| x.path()) {
                    for part in r
                        .class(&m, around)
                        .into_iter()
                        .flat_map(|c| r.parts(&c.name))
                    {
                        read_steps(r, class, &part.name, &part.body, action, out, depth + 1);
                    }
                }
            }
            "included" => {
                if let Some(f) = block_of(args) {
                    read_steps(r, class, around, &f.body(), action, out, depth + 1);
                }
            }
            "before_action" | "prepend_before_action" | "before_filter" | "around_action"
                if meant =>
            {
                for x in plain(args) {
                    if let Some(name) = text(r, x, &l) {
                        let f = r.method(class, &name).cloned();
                        out.push(Step { name, f });
                    }
                }
                if let Some(f) = block_of(args) {
                    out.push(Step {
                        name: String::new(),
                        f: Some(Rc::clone(f)),
                    });
                }
            }
            "http_basic_authenticate_with" | "doorkeeper_authorize!" if meant => out.push(Step {
                name: name.to_owned(),
                f: None,
            }),
            "skip_before_action" | "skip_before_filter" if meant => {
                let names: Vec<String> = plain(args).filter_map(|x| text(r, x, &l)).collect();
                out.retain(|s| !names.contains(&s.name));
            }
            "allow_unauthenticated_access" if meant => {
                out.retain(|s| s.name != "require_authentication");
            }
            _ => {}
        }
    }
}
