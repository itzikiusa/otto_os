//! Grape: APIs with namespaces, versions, declared parameters and mounts.

use std::rc::Rc;

use serde_json::{json, Value};

use super::hooks::more;
use super::parse::{ask, block_of, labelled, plain, Ruby};
use super::routes::{
    code, each, guard, items, optional, parses_json, pattern, text, texts, under, verb, Mount,
    Route, Routes, RUN_TIME,
};
use super::schema::{known, named};
use crate::langs::tokens::out::{param, reply, unread, Locals, Login, Sink, JSON, MULTIPART};
use crate::langs::tokens::syn::{walk_all, Arg, Func, Ty, E, X};
use crate::model::{self, Param, Place, Reply, Request, Scheme};

pub(super) const APIS: &[&str] = &["Grape.API", "Grape.API.Instance"];

/// A declared parameter.
#[derive(Clone)]
struct Row {
    name: String,
    schema: Value,
    required: bool,
    doc: Option<String>,
    file: bool,
}

/// What a `desc` said.
#[derive(Clone, Default)]
struct About {
    summary: Option<String>,
    detail: Option<String>,
    replies: Vec<Reply>,
    headers: Vec<(String, bool)>,
    deprecated: bool,
}

#[derive(Clone, Default)]
struct Ctx {
    /// Where APIs are mounted, in front of everything else.
    at: String,
    prefix: String,
    versions: Vec<String>,
    path: String,
    rows: Vec<Row>,
    hints: Vec<(String, String)>,
    before: Vec<Rc<Func>>,
    logins: Vec<Login>,
    /// Parameters of every route, such as the one with the version.
    shared: Vec<Param>,
    /// What the API was given when it was mounted.
    config: Option<X>,
    l: Locals,
    class: String,
}

pub(super) struct Grape<'g, 'p> {
    pub r: &'p Ruby,
    pub sink: &'g mut Sink<'p>,
    pub out: Routes,
    depth: u32,
    /// Modules of the program with functions for the APIs.
    modules: Vec<String>,
    /// Functions that are being read now.
    open: Vec<String>,
}

impl<'g, 'p> Grape<'g, 'p> {
    pub fn new(r: &'p Ruby, sink: &'g mut Sink<'p>) -> Self {
        Self {
            r,
            sink,
            out: Routes::default(),
            depth: 0,
            modules: Vec::new(),
            open: Vec::new(),
        }
    }

    /// The APIs another one mounts.
    pub fn mounted(r: &Ruby) -> Vec<String> {
        let mut out = Vec::new();
        for c in r.classes.iter().filter(|c| r.is_a(c, APIS)) {
            walk_all(&c.body, &mut |x| {
                if let Some((None, "mount", args)) = ask(x) {
                    for x in plain(args) {
                        let apps: Vec<X> = match &x.e {
                            E::Map(all) => all.iter().map(|(k, _)| Rc::clone(k)).collect(),
                            _ => vec![Rc::clone(x)],
                        };
                        let known = apps.iter().filter_map(|x| r.class(&x.path()?, &c.name));
                        out.extend(known.map(|c| c.name.clone()));
                    }
                }
            });
        }
        out
    }

    pub fn api(&mut self, class: &str, at: &Mount) {
        let guards = at.guards.iter().filter(|g| !parses_json(g));
        let ctx = Ctx {
            at: at.at.clone(),
            logins: guards.map(|g| guard(self.r, self.sink, g)).collect(),
            ..Ctx::default()
        };
        self.class(class, &ctx);
    }

    /// The statements of a class behind those of its parents.
    fn class(&mut self, name: &str, ctx: &Ctx) {
        if self.depth > 20 {
            return;
        }
        let r = self.r;
        let mut chain = vec![name.to_owned()];
        while chain.len() < 8 {
            let last = chain[chain.len() - 1].clone();
            let parent = r.parts(&last).find_map(|c| c.parent.clone());
            match parent.and_then(|p| r.class(&p, &last)) {
                Some(c) if !chain.contains(&c.name) => chain.push(c.name.clone()),
                _ => break,
            }
        }
        let mut ctx = ctx.clone();
        name.clone_into(&mut ctx.class);
        for name in chain.iter().rev() {
            for part in r.parts(name) {
                ctx.l.file = part.file;
                self.block(&part.body, &mut ctx);
            }
        }
    }

    fn inside(&mut self, args: &[Arg], ctx: &Ctx) {
        if let Some(f) = block_of(args) {
            self.block(&f.body(), &mut ctx.clone());
        }
    }

    fn block(&mut self, body: &[X], ctx: &mut Ctx) {
        self.depth += 1;
        // A `params` or `desc` belongs to what comes next.
        let mut rows: Vec<Row> = Vec::new();
        let mut about = About::default();
        let deep = self.depth >= 40;
        for x in body.iter().take_while(|_| !deep) {
            if let E::Assign(to, v) = &x.e {
                if let E::Name(parts, _) = &to.e {
                    ctx.l
                        .vars
                        .insert(Rc::clone(&parts[0]), (None, Some(Rc::clone(v))));
                }
                continue;
            }
            match &x.e {
                E::Branch(_, arms) => {
                    for arm in arms {
                        self.block(&arm.body, &mut ctx.clone());
                    }
                    continue;
                }
                E::Block(all) => {
                    self.block(all, ctx);
                    continue;
                }
                _ => {}
            }
            let r = self.r;
            let l = ctx.l.clone();
            let looped = each(r, x, &l, &mut |f, l| {
                let mut inner = ctx.clone();
                inner.l = l.clone();
                self.block(&f.body(), &mut inner);
            });
            if looped {
                continue;
            }
            let Some((_, name, args)) = ask(x) else {
                continue;
            };
            match name {
                "params" => {
                    rows = block_of(args)
                        .map(|f| self.rows(&f.body(), ctx, 0))
                        .unwrap_or_default()
                }
                "desc" => about = self.about(args, ctx),
                "get" | "post" | "put" | "patch" | "delete" | "options" | "head" | "route"
                | "query" => {
                    let rows = std::mem::take(&mut rows);
                    self.route(x, name, args, ctx, (rows, std::mem::take(&mut about)));
                }
                "mounted" => self.inside(args, ctx),
                // `given configuration[:open] do`
                "given" => {
                    let l = &ctx.l;
                    let off = plain(args).next().is_some_and(|x| match &x.e {
                        E::Index(..) => match (setting(x, l), &ctx.config) {
                            (Some(v), _) => matches!(v.e, E::Bool(false) | E::Null),
                            (None, Some(_)) => true,
                            (None, None) => false,
                        },
                        _ => false,
                    });
                    if !off {
                        self.inside(args, ctx);
                    }
                }
                "namespace" | "resource" | "resources" | "group" | "segment" | "route_param" => {
                    let mut inner = ctx.clone();
                    inner.rows.append(&mut rows);
                    about = About::default();
                    if self.namespace(x, name, args, &mut inner) {
                        self.inside(args, &inner);
                    }
                }
                "scope" => self.inside(args, ctx),
                _ => {
                    self.setting(x, name, args, ctx);
                    self.elsewhere(x, ctx);
                }
            }
        }
        self.depth -= 1;
    }

    /// What modules and functions of the program add here.
    fn elsewhere(&mut self, x: &X, ctx: &mut Ctx) {
        for more in more(self.r, &ctx.class, &mut self.modules, x, &ctx.l) {
            if self.open.contains(&more.name) {
                continue;
            }
            self.open.push(more.name);
            let own = std::mem::replace(&mut ctx.l, more.l);
            self.block(&more.body, ctx);
            ctx.l = own;
            self.open.pop();
        }
    }

    /// Gives false when the path is not known.
    fn namespace(&mut self, x: &X, name: &str, args: &[Arg], ctx: &mut Ctx) -> bool {
        let r = self.r;
        let own = plain(args).next();
        let part = own.map_or(Some(String::new()), |x| text(r, x, &ctx.l));
        let Some(mut part) = part else {
            self.out.look(ctx.l.file, x, RUN_TIME);
            return false;
        };
        if name == "route_param" {
            let schema = labelled(args, "type").map(|t| self.schema(&named(t), ctx));
            ctx.rows.push(Row {
                name: part.clone(),
                schema: schema.unwrap_or_else(|| json!({"type": "string"})),
                required: true,
                doc: None,
                file: false,
            });
            part = format!(":{part}");
        }
        ctx.path = under(&ctx.path, &part);
        ctx.hints.extend(limits(args));
        true
    }

    fn setting(&mut self, x: &X, name: &str, args: &[Arg], ctx: &mut Ctx) {
        let r = self.r;
        let all: Vec<String> = plain(args).flat_map(|x| texts(r, x, &ctx.l)).collect();
        match name {
            "prefix" => ctx.prefix = all.first().cloned().unwrap_or_default(),
            "version" => {
                let using = labelled(args, "using").and_then(|x| text(r, x, &ctx.l));
                let written = using.as_ref().is_none_or(|u| u == "path");
                let versions = if written { all } else { Vec::new() };
                let strict = matches!(labelled(args, "strict").map(|x| &x.e), Some(E::Bool(true)));
                let asked = match using.as_deref() {
                    Some("accept_version_header") => {
                        Some((Place::Header, "Accept-Version".to_owned()))
                    }
                    Some("param") => {
                        let name = labelled(args, "parameter").and_then(|x| text(r, x, &ctx.l));
                        Some((Place::Query, name.unwrap_or_else(|| "apiver".to_owned())))
                    }
                    _ => None,
                };
                let asked = asked.map(|(place, name)| {
                    let needed = strict && place == Place::Header;
                    param(place, &name, json!({"type": "string"}), needed)
                });
                match block_of(args) {
                    Some(f) => {
                        let mut inner = ctx.clone();
                        inner.versions = versions;
                        inner.shared.extend(asked);
                        self.block(&f.body(), &mut inner);
                    }
                    None => {
                        ctx.versions = versions;
                        ctx.shared.extend(asked);
                    }
                }
            }
            "before" | "before_validation" | "after_validation" => {
                ctx.before.extend(block_of(args).cloned());
            }
            "http_basic" => ctx.logins.push(Login::Needs(vec![Scheme::Basic])),
            "auth" => {
                let login = match all.first().map(String::as_str) {
                    Some("http_basic") => Login::Needs(vec![Scheme::Basic]),
                    Some(name) => self.strategy(name),
                    None => Login::Unclear,
                };
                ctx.logins.push(login);
            }
            "use" => {
                let what = plain(args)
                    .next()
                    .and_then(|x| x.path())
                    .unwrap_or_default();
                if !what.is_empty() {
                    ctx.logins.push(guard(r, self.sink, &what));
                }
            }
            "mount" => self.mount(x, args, ctx),
            "add_swagger_documentation" => {
                let at = labelled(args, "mount_path").and_then(|x| text(r, x, &ctx.l));
                let at = at.unwrap_or_else(|| "/swagger_doc".to_owned());
                for path in [at.clone(), under(&at, ":name")] {
                    let route = Route {
                        methods: vec!["GET".to_owned()],
                        summary: Some("The description of this API".to_owned()),
                        replies: vec![reply(200, JSON, json!({"type": "object"}))],
                        ..Route::default()
                    };
                    self.place(x, route, &path, ctx);
                }
            }
            _ => {}
        }
    }

    /// `Grape::Middleware::Auth::Strategies.add(:key, KeyLogin, ..)`
    fn strategy(&self, name: &str) -> Login {
        let r = self.r;
        let mut class: Option<String> = None;
        let mut see = |x: &X| {
            let Some((Some(on), "add", args)) = ask(x) else {
                return;
            };
            let mut given = plain(args);
            let named = given
                .next()
                .is_some_and(|x| matches!(&x.e, E::Str(s) if &**s == name));
            if named && on.path().is_some_and(|p| p.ends_with("Auth.Strategies")) {
                class = given.next().and_then(|x| x.path());
            }
        };
        for (_, x) in &r.p.top {
            see(x);
        }
        for c in &r.classes {
            walk_all(&c.body, &mut see);
        }
        let login = match class {
            Some(class) => guard(r, self.sink, &class),
            None => self.sink.login_in(name, &[]),
        };
        // It is a login in any case.
        if matches!(login, Login::No) {
            Login::Unclear
        } else {
            login
        }
    }

    fn mount(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let with = labelled(args, "with").cloned();
        for given in plain(args) {
            let apps: Vec<(X, String)> = match &given.e {
                E::Map(all) => all
                    .iter()
                    .filter_map(|(k, v)| Some((Rc::clone(k), text(r, v, &ctx.l)?)))
                    .collect(),
                _ => vec![(Rc::clone(given), String::new())],
            };
            for (app, at) in apps {
                let class = app
                    .path()
                    .and_then(|p| r.class(&p, &ctx.class))
                    .map(|c| c.name.clone());
                let mut inner = ctx.clone();
                if let (None, Some(f)) = (&class, code(r, &app, &ctx.l)) {
                    // Some lines of code are an application too.
                    let route = Route {
                        handler: Some(f),
                        ..Route::default()
                    };
                    self.place(x, route, &at, ctx);
                    continue;
                }
                inner.at = under(&ctx.at, &at);
                if let Some(with) = &with {
                    inner.config = Some(Rc::clone(with));
                    inner
                        .l
                        .vars
                        .insert(Rc::from("configuration"), (None, Some(Rc::clone(with))));
                }
                match class {
                    Some(class) => self.class(&class, &inner),
                    None => self
                        .out
                        .look(ctx.l.file, x, "The API mounted here was not found."),
                }
            }
        }
    }

    fn route(&mut self, x: &X, name: &str, args: &[Arg], ctx: &Ctx, said: (Vec<Row>, About)) {
        let r = self.r;
        let mut given: Vec<X> = plain(args).cloned().collect();
        let methods: Vec<String> = match verb(name) {
            Some(m) => vec![m.to_owned()],
            None if name == "query" => vec!["QUERY".to_owned()],
            None => {
                // `route :any, '*path' do`, `route ['GET', 'POST'], '/x' do`
                if given.is_empty() {
                    return;
                }
                let all = texts(r, &given.remove(0), &ctx.l);
                let any = all.iter().any(|m| m == "any");
                let all = all.iter().map(|m| m.to_uppercase());
                if any {
                    Vec::new()
                } else {
                    all.collect()
                }
            }
        };
        let paths: Vec<Option<String>> = if given.is_empty() {
            vec![Some(String::new())]
        } else {
            let all = given
                .iter()
                .flat_map(|x| items(r, x, &ctx.l).unwrap_or_else(|| vec![Rc::clone(x)]));
            all.map(|x| text(r, &x, &ctx.l)).collect()
        };
        let (mut rows, about) = said;
        for old in &ctx.rows {
            if !rows.iter().any(|r| r.name == old.name) {
                rows.push(old.clone());
            }
        }
        // What is behind the path belongs to it as well.
        let open = matches!(labelled(args, "anchor").map(|x| &x.e), Some(E::Bool(false)));
        for path in paths {
            let Some(mut path) = path else {
                self.out.look(ctx.l.file, x, RUN_TIME);
                continue;
            };
            if open {
                path = format!("{}/*path", path.trim_end_matches('/'));
            }
            let mut inner = ctx.clone();
            inner.hints.extend(limits(args));
            let whole = format!("{}/{path}", ctx.path);
            let sends = methods
                .iter()
                .any(|m| matches!(m.as_str(), "POST" | "PUT" | "PATCH" | "QUERY"));
            let in_path: Vec<String> = whole
                .split(['/', '.', '(', ')'])
                .filter_map(|s| s.strip_prefix([':', '*']))
                .map(str::to_owned)
                .collect();
            let mut params = Vec::new();
            let mut fields: Vec<Row> = Vec::new();
            for row in &rows {
                let place = if in_path.contains(&row.name) {
                    Place::Path
                } else if sends {
                    fields.push(row.clone());
                    continue;
                } else {
                    Place::Query
                };
                let needed = row.required || place == Place::Path;
                let mut p = param(place, &row.name, row.schema.clone(), needed);
                p.description.clone_from(&row.doc);
                params.push(p);
            }
            for (name, required) in &about.headers {
                params.push(param(
                    Place::Header,
                    name,
                    json!({"type": "string"}),
                    *required,
                ));
            }
            let request = (!fields.is_empty()).then(|| {
                let mime = if fields.iter().any(|f| f.file) {
                    MULTIPART
                } else {
                    JSON
                };
                let required = fields.iter().any(|f| f.required);
                Request::Bodies {
                    bodies: vec![model::Body {
                        mime: mime.to_owned(),
                        schema: object(fields),
                    }],
                    required,
                }
            });
            let route = Route {
                methods: methods.clone(),
                handler: block_of(args).cloned(),
                vars: ctx.l.clone(),
                name: ctx.class.clone(),
                params,
                request,
                replies: about.replies.clone(),
                summary: about.summary.clone(),
                description: about.detail.clone(),
                deprecated: about.deprecated,
                ..Route::default()
            };
            self.place(x, route, &path, &inner);
        }
    }

    /// Put a route below everything around it.
    fn place(&mut self, x: &X, mut route: Route, path: &str, ctx: &Ctx) {
        route.fw = "grape";
        route.json = true;
        route.file = ctx.l.file;
        route.line = x.line;
        route.hints.clone_from(&ctx.hints);
        for f in &ctx.before {
            route.logins.push(self.sink.login_in("", &[&f.src]));
            route.before.push(Rc::clone(f));
        }
        route.logins.extend(ctx.logins.iter().cloned());
        route.params.extend(ctx.shared.iter().cloned());
        route.config.clone_from(&ctx.config);
        route.parsed = true;
        let versions = if ctx.versions.is_empty() {
            vec![String::new()]
        } else {
            ctx.versions.clone()
        };
        for version in versions {
            let front = under(&under(&ctx.at, &ctx.prefix), &version);
            let whole = under(&under(&front, &ctx.path), path);
            for path in optional(&whole) {
                route.path = if path.is_empty() {
                    "/".to_owned()
                } else {
                    path
                };
                // The usual status is another one for each method.
                let methods = std::mem::take(&mut route.methods);
                for method in &methods {
                    self.out.all.push(Route {
                        methods: vec![method.clone()],
                        ..route.clone()
                    });
                }
                if methods.is_empty() {
                    self.out.all.push(route.clone());
                }
                route.methods = methods;
            }
        }
    }

    // ----- declarations -----

    fn schema(&mut self, ty: &Ty, ctx: &Ctx) -> Value {
        let ty = known(self.r, ty, &ctx.class);
        self.sink.schema(&ty, ctx.l.file)
    }

    /// The parameters of a `params` block.
    fn rows(&mut self, body: &[X], ctx: &Ctx, depth: u8) -> Vec<Row> {
        let r = self.r;
        let mut out: Vec<Row> = Vec::new();
        if depth > 10 {
            return out;
        }
        for x in body {
            let Some((_, name, args)) = ask(x) else {
                continue;
            };
            let inner = |s: &mut Self| {
                block_of(args)
                    .map(|f| s.rows(&f.body(), ctx, depth + 1))
                    .unwrap_or_default()
            };
            match name {
                "requires" | "optional" | "group" => {
                    let nested = inner(self);
                    let required = name != "optional";
                    for x in plain(args) {
                        let Some(name) = text(r, x, &ctx.l) else {
                            continue;
                        };
                        if name == "all" || name == "none" {
                            continue;
                        }
                        out.push(self.row(&name, args, nested.clone(), required, ctx));
                    }
                }
                "with" => {
                    let mut all = inner(self);
                    let shared = self.row("", args, Vec::new(), false, ctx);
                    for row in &mut all {
                        if model::is_unknown_schema(&row.schema) {
                            row.schema = shared.schema.clone();
                        }
                    }
                    out.extend(all);
                }
                "given" => out.extend(inner(self).into_iter().map(|mut r| {
                    r.required = false;
                    r
                })),
                "use" | "includes" => {
                    for name in plain(args).filter_map(|x| text(r, x, &ctx.l)) {
                        if let Some(f) = self.shared(&name) {
                            out.extend(self.rows(&f.body(), ctx, depth + 1));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// `params :pagination do` in the helpers of any class.
    fn shared(&self, name: &str) -> Option<Rc<Func>> {
        let mut found = None;
        for c in &self.r.classes {
            walk_all(&c.body, &mut |x| {
                if let Some((None, "params", args)) = ask(x) {
                    let named = plain(args)
                        .next()
                        .is_some_and(|x| matches!(&x.e, E::Str(s) if &**s == name));
                    if named && found.is_none() {
                        found = block_of(args).cloned();
                    }
                }
            });
        }
        found
    }

    fn row(
        &mut self,
        name: &str,
        args: &[Arg],
        nested: Vec<Row>,
        required: bool,
        ctx: &Ctx,
    ) -> Row {
        let r = self.r;
        let ty = labelled(args, "type").map(named).unwrap_or_default();
        let file = ty.is(&["File", "UploadedFile"]);
        let mut schema = if !nested.is_empty() {
            let one = object(nested);
            let many =
                ty.is(&["Array", "[]"]) || ty.name.is_empty() && labelled(args, "type").is_none();
            if many {
                json!({"type": "array", "items": one})
            } else {
                one
            }
        } else if let Some(E::List(all)) = labelled(args, "oneof").map(|x| &x.e) {
            // One of several shapes, each a block of its own.
            let all = all.iter().filter_map(|x| code(r, x, &ctx.l));
            let blocks: Vec<Rc<Func>> = all.collect();
            let shapes = blocks
                .iter()
                .map(|f| object(self.rows(&f.body(), ctx, 5)))
                .collect();
            model::any_of(shapes)
        } else if ty.name.is_empty() {
            model::unknown_schema()
        } else {
            self.schema(&ty, ctx)
        };
        let known = schema.as_object_mut().filter(|m| !m.contains_key("$ref"));
        if let Some(map) = known {
            let literal = |x: &X| match &x.e {
                E::Str(s) => Some(json!(&**s)),
                E::Num(n) => Some(json!(n)),
                E::Bool(b) => Some(json!(b)),
                _ => None,
            };
            if let Some(x) = labelled(args, "values") {
                match &x.e {
                    E::Bin(op, a, b) if op.starts_with("..") => {
                        if let (E::Num(a), E::Num(b)) = (&a.e, &b.e) {
                            map.insert("minimum".to_owned(), json!(a));
                            map.insert("maximum".to_owned(), json!(b));
                        }
                    }
                    _ => {
                        let all = items(r, x, &ctx.l).unwrap_or_default();
                        let all: Vec<Value> = all.iter().filter_map(literal).collect();
                        if !all.is_empty() {
                            map.insert("enum".to_owned(), json!(all));
                        }
                    }
                }
            }
            if let Some(v) = labelled(args, "default").and_then(literal) {
                map.insert("default".to_owned(), v);
            }
            if let Some(p) = labelled(args, "regexp").and_then(pattern) {
                map.insert("pattern".to_owned(), json!(p));
            }
        }
        Row {
            name: name.to_owned(),
            schema,
            required,
            doc: labelled(args, "desc").and_then(|x| text(r, x, &ctx.l)),
            file,
        }
    }

    /// `desc 'x', success: Entity` and the same as a block.
    fn about(&mut self, args: &[Arg], ctx: &Ctx) -> About {
        let r = self.r;
        let mut out = About {
            summary: plain(args).next().and_then(|x| text(r, x, &ctx.l)),
            ..About::default()
        };
        let many = matches!(
            labelled(args, "is_array").map(|x| &x.e),
            Some(E::Bool(true))
        );
        let mut said: Vec<(String, X)> = Vec::new();
        for a in args.iter().filter(|a| a.label.as_deref() != Some("do")) {
            if let Some(label) = &a.label {
                said.push((label.to_string(), Rc::clone(&a.v)));
            }
        }
        if let Some(f) = block_of(args) {
            for x in f.body().iter() {
                if let Some((_, name, args)) = ask(x) {
                    if let Some(v) = plain(args).next() {
                        said.push((name.to_owned(), Rc::clone(v)));
                    }
                }
            }
        }
        for (name, v) in said {
            match name.as_str() {
                "detail" => out.detail = text(r, &v, &ctx.l),
                "deprecated" => out.deprecated = matches!(v.e, E::Bool(true)),
                "success" | "entity" => {
                    let all = match &v.e {
                        E::List(all) => all.clone(),
                        _ => vec![v],
                    };
                    for x in all {
                        let mut reply = self.stated(&x, 200, ctx);
                        if let (Some(of), true) = (&mut reply.schema, many) {
                            if of.get("items").is_none() {
                                *of = json!({"type": "array", "items": of});
                            }
                        }
                        out.replies.push(reply);
                    }
                }
                "failure" | "http_codes" => {
                    for x in items(r, &v, &ctx.l).unwrap_or_default() {
                        let reply = self.stated(&x, 400, ctx);
                        out.replies.push(reply);
                    }
                }
                "headers" => {
                    let E::Map(all) = &v.e else { continue };
                    for (k, v) in all {
                        let Some(name) = text(r, k, &ctx.l) else {
                            continue;
                        };
                        let needed = match &v.e {
                            E::Map(all) => all.iter().any(|(k, v)| {
                                matches!(&k.e, E::Str(s) if &**s == "required")
                                    && matches!(v.e, E::Bool(true))
                            }),
                            _ => false,
                        };
                        out.headers.push((name, needed));
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// `Entity`, `[404, 'Not found', Entity]` or `{ code: 201, model: Entity }`.
    fn stated(&mut self, x: &X, usual: i64, ctx: &Ctx) -> Reply {
        let mut code = usual;
        let mut of = None;
        let mut many = false;
        match &x.e {
            E::List(all) => {
                for x in all {
                    match &x.e {
                        E::Num(n) => code = *n,
                        E::Name(..) => of = Some(Rc::clone(x)),
                        _ => {}
                    }
                }
            }
            E::Map(all) => {
                for (k, v) in all {
                    match (&k.e, &v.e) {
                        (E::Str(k), E::Num(n)) if &**k == "code" => code = *n,
                        (E::Str(k), E::Name(..)) if matches!(&**k, "model" | "entity") => {
                            of = Some(Rc::clone(v));
                        }
                        (E::Str(k), E::Bool(b)) if &**k == "is_array" => many = *b,
                        _ => {}
                    }
                }
            }
            _ => of = Some(Rc::clone(x)),
        }
        let Some(of) = of else {
            return if (200..300).contains(&code) {
                unread(Some(code))
            } else {
                // What `error!` makes of a message.
                reply(
                    code,
                    JSON,
                    json!({"type": "object", "properties": {"error": {"type": "string"}}}),
                )
            };
        };
        let one = self.schema(&named(&of), ctx);
        reply(
            code,
            JSON,
            if many {
                json!({"type": "array", "items": one})
            } else {
                one
            },
        )
    }
}

/// `configuration[:open]`
fn setting(x: &X, l: &Locals) -> Option<X> {
    let E::Index(on, args) = &x.e else {
        return None;
    };
    let name = on
        .path()
        .or_else(|| ask(on).map(|(_, name, _)| name.to_owned()))?;
    let (_, Some(v)) = l.vars.get(name.as_str())? else {
        return None;
    };
    let (E::Map(all), E::Str(key)) = (&v.e, &args.first()?.v.e) else {
        return None;
    };
    let (_, v) = all
        .iter()
        .find(|(k, _)| matches!(&k.e, E::Str(k) if k == key))?;
    Some(Rc::clone(v))
}

fn limits(args: &[Arg]) -> Vec<(String, String)> {
    let Some(E::Map(all)) = labelled(args, "requirements").map(|x| &x.e) else {
        return Vec::new();
    };
    all.iter()
        .filter_map(|(k, v)| match &k.e {
            E::Str(name) => Some((name.to_string(), pattern(v)?)),
            _ => None,
        })
        .collect()
}

fn object(rows: Vec<Row>) -> Value {
    let required = rows
        .iter()
        .filter(|r| r.required)
        .map(|r| r.name.clone())
        .collect();
    let props = rows.into_iter().map(|r| {
        let mut schema = r.schema;
        if let (Some(doc), Some(map)) = (r.doc, schema.as_object_mut()) {
            if !map.contains_key("$ref") {
                map.insert("description".to_owned(), json!(doc));
            }
        }
        (r.name, schema)
    });
    model::object_schema(props.collect(), required)
}
